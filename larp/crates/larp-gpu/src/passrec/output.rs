fn writer() -> &'static Mutex<std::sync::mpsc::Sender<Job>> {
    static WRITER: OnceLock<Mutex<std::sync::mpsc::Sender<Job>>> = OnceLock::new();
    WRITER.get_or_init(|| {
        let (send, receive) = std::sync::mpsc::channel::<Job>();
        let spawned = std::thread::Builder::new().name("pass recorder".into()).spawn(move || write_loop(&receive));
        if let Err(e) = spawned {
            tracing::warn!(error = %e, "pass recorder: no writer thread; nothing is saved");
        }
        Mutex::new(send)
    })
}

fn send(job: Job) {
    let bytes = match &job {
        Job::Write(_, _, b) => b.len() as u64,
        Job::Append(_, t) => t.len() as u64,
    };
    QUEUED.fetch_add(bytes, Relaxed);
    add(at::QUEUED_BYTES, bytes);
    if lock(writer()).send(job).is_err() {
        QUEUED.fetch_sub(bytes, Relaxed);
    }
}

fn write_file(path: &Path, head: Option<[u32; 5]>, bytes: &[u8]) -> u64 {
    use std::io::Write;
    let made = std::fs::File::create(path).and_then(|mut f| {
        if let Some(h) = head {
            f.write_all(b"PRB1")?;
            for w in h {
                f.write_all(&w.to_le_bytes())?;
            }
        }
        f.write_all(bytes)
    });
    match made {
        Ok(()) => {
            let n = bytes.len() as u64 + if head.is_some() { 24 } else { 0 };
            add(at::WRITTEN_BYTES, n);
            SESSION_WRITTEN.fetch_add(n, Relaxed);
            n
        }
        Err(e) => {
            static SAID: AtomicU32 = AtomicU32::new(0);
            if SAID.fetch_add(1, Relaxed) < 8 {
                tracing::warn!(error = %e, path = %path.display(), "pass recorder: a file was not written");
            }
            0
        }
    }
}

fn append(path: &Path, text: &str) {
    use std::io::Write;
    let _ = std::fs::OpenOptions::new().create(true).append(true).open(path).and_then(|mut f| f.write_all(text.as_bytes()));
}

/// The writer thread: every job queued, then the chunks that are ready. The
/// jobs come first and all of them, so that a frame's index lines are not
/// kept waiting behind the chunks of the frames before it.
fn write_loop(receive: &std::sync::mpsc::Receiver<Job>) {
    let run = |job: Job| match job {
        Job::Write(path, head, bytes) => {
            write_file(&path, head, &bytes);
            QUEUED.fetch_sub(bytes.len() as u64, Relaxed);
        }
        Job::Append(path, text) => {
            append(&path, &text);
            QUEUED.fetch_sub(text.len() as u64, Relaxed);
        }
    };
    loop {
        match receive.recv_timeout(std::time::Duration::from_millis(4)) {
            Ok(job) => {
                run(job);
                while let Ok(job) = receive.try_recv() {
                    run(job);
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
        }
        write_chunks();
    }
}

/// The toggle's chunks whose copies have all run on the card (or whose
/// lists were never submitted): written out and given back to the pool.
/// A chunk is written as one file, `pack-<n>.bin`, and each copy in it is a
/// line of the folder's `packs.txt`: the copy's name as the index has it,
/// the pack, the copy's first byte and length in it, and for a texture the
/// five words a `PRB1` header holds. A file for each copy is some two
/// hundred files a frame, and under Proton the writer makes a few hundred a
/// second: the pool then stood full and ten frames in eleven were dropped.
fn write_chunks() {
    use std::fmt::Write;
    static PACKS: AtomicU64 = AtomicU64::new(0);
    let finished = crate::host::finished();
    let now = crate::queue::presented();
    let ready: Vec<(usize, ID3D12Resource, u64, Vec<Entry>)> = with_alloc(|a| {
        let mut ready = Vec::new();
        for (i, ch) in a.chunks.iter_mut().enumerate() {
            let Some(sealed) = ch.sealed else { continue };
            if !ch.busy || ch.writing {
                continue;
            }
            let given_up = now > sealed + GIVE_UP;
            // A dropped copy is still the card's to write until its list ran.
            let done = ch.entries.iter().all(|e| e.ordinal.map_or(given_up, |o| o <= finished));
            if done {
                ch.writing = true;
                ready.push((i, ch.buffer.clone(), ch.used, std::mem::take(&mut ch.entries)));
            }
        }
        ready
    });
    for (i, buffer, used, entries) in ready {
        let mut data = std::ptr::null_mut();
        let range = D3D12_RANGE { Begin: 0, End: used as usize };
        // SAFETY: a read-back buffer whose copies have run.
        let mapped = unsafe { buffer.Map(0, Some(&range), Some(&mut data)) }.is_ok() && !data.is_null();
        let pack = format!("pack-{}.bin", PACKS.fetch_add(1, Relaxed));
        let mut lines = String::new();
        let mut folder = None;
        for e in &entries {
            match (&e.path, mapped && !e.dropped && e.ordinal.is_some_and(|o| o <= finished)) {
                (Some(path), true) => {
                    let name = path.file_name().map_or(String::new(), |n| n.to_string_lossy().into_owned());
                    let _ = write!(lines, "{name} {pack} {} {}", e.offset, e.len);
                    for w in e.head.iter().flatten() {
                        let _ = write!(lines, " {w}");
                    }
                    lines.push('\n');
                    folder = folder.or(path.parent());
                }
                _ => add(at::LOST, u64::from(!e.dropped)),
            }
        }
        if let Some(folder) = folder {
            // SAFETY: the mapped range (a line was written only if mapped).
            let bytes = unsafe { std::slice::from_raw_parts(data.cast::<u8>(), used as usize) };
            if write_file(&folder.join(&pack), None, bytes) > 0 {
                append(&folder.join("packs.txt"), &lines);
            }
        }
        if mapped {
            // SAFETY: mapped above; nothing written.
            unsafe { buffer.Unmap(0, Some(&D3D12_RANGE { Begin: 0, End: 0 })) };
        }
        with_alloc(|a| {
            let ch = &mut a.chunks[i];
            (ch.used, ch.busy, ch.sealed, ch.writing) = (0, false, None, false);
        });
    }
}

// ----------------------------------------------------------------------------
// The ring's save

/// The list a save reads the ring back with, and the read-back buffer.
struct Saver {
    list: HostList,
    staging: ID3D12Resource,
}

// SAFETY: the host's objects are free-threaded (as `crate::host::Host`'s,
// which holds lists likewise); the list is used under the lock alone.
unsafe impl Send for Saver {}

static SAVER: Mutex<Option<Saver>> = Mutex::new(None);

fn save(frame: u64, named: u64, n: u32, why: &str) {
    let started = std::time::Instant::now();
    let frames: Vec<Frame> = {
        let mut all = lock(&FRAMES);
        let n = all.ring.iter().take_while(|f| f.frame <= frame).count();
        all.ring.drain(..n).collect()
    };
    let (ring, head, cap) = match with_alloc(|a| {
        a.frozen = true;
        a.ring.as_ref().map(|r| (r.buffer.clone(), r.head, r.cap))
    }) {
        Some(r) => r,
        None => {
            with_alloc(|a| a.frozen = false);
            tracing::debug!("pass recorder: {why}; nothing in the ring to save");
            return;
        }
    };
    let folder = base().join(format!("record-{named}-{n}"));
    if let Err(e) = std::fs::create_dir_all(&folder) {
        with_alloc(|a| a.frozen = false);
        tracing::warn!(error = %e, folder = %folder.display(), "pass recorder: no folder for the save");
        return;
    }
    // The ring's copies still there: (byte in the ring, bytes, file, header).
    let mut reads: Vec<(u64, u64, PathBuf, Option<[u32; 5]>)> = Vec::new();
    let valid = |pos: u64| head <= pos + cap;
    for f in &frames {
        for e in &f.execs {
            for t in &e.copies {
                if let Outcome::Copied(Dest::Ring { pos, len }) = t.outcome
                    && valid(pos)
                {
                    reads.push((pos % cap, len, folder.join(format!("f{}-{}", e.frame, t.tail(e.id))), Some(t.header())));
                }
            }
            for (k, c) in e.consts.iter().enumerate() {
                if let Ok(Dest::Ring { pos, len }) = c.card
                    && valid(pos)
                {
                    reads.push((pos % cap, len, folder.join(format!("f{}-e{}-c{k}-card.bin", e.frame, e.id)), None));
                }
            }
        }
    }
    let total: u64 = reads.iter().map(|r| r.1).sum();
    let read = read_back(&ring, &reads);
    with_alloc(|a| a.frozen = false);
    let index = index_text(&frames, "ring save", why, Some((&|pos: u64| valid(pos)) as &dyn Fn(u64) -> bool), &[]);
    send(Job::Write(folder.join("index.txt"), None, index.into_bytes()));
    for f in &frames {
        constant_files(&folder, f);
    }
    TRIGGERS[2].fetch_add(1, Relaxed);
    tracing::debug!(
        "pass recorder: {why}: saved {} frames ({}..{}) to {}: {} of {} copies read back from the ring ({} MiB), the \
         title held {:.1} ms",
        frames.len(),
        frames.first().map_or(0, |f| f.frame),
        frames.last().map_or(0, |f| f.frame),
        folder.display(),
        read,
        reads.len(),
        total >> 20,
        started.elapsed().as_secs_f64() * 1e3,
    );
}

/// Reads `reads` back from `ring` in batches through the read-back buffer,
/// each batch a list run and waited for; hands the bytes to the writer.
/// The copies read back.
fn read_back(ring: &ID3D12Resource, reads: &[(u64, u64, PathBuf, Option<[u32; 5]>)]) -> usize {
    let Some(host) = crate::host::host() else { return 0 };
    let mut saver = lock(&SAVER);
    if saver.is_none() {
        let list = host.new_closed_list(crate::allocators::DIRECT).ok();
        let staging = buffer(D3D12_HEAP_TYPE_READBACK, STAGING, D3D12_RESOURCE_STATE_COPY_DEST);
        if let (Some(list), Some(staging)) = (list, staging) {
            *saver = Some(Saver { list, staging });
        }
    }
    let Some(s) = saver.as_ref() else {
        tracing::warn!("pass recorder: no list or read-back buffer for a save");
        return 0;
    };
    let mut done = 0;
    let mut i = 0;
    while i < reads.len() {
        // A batch: what fits the staging buffer; a copy larger than it alone,
        // through a buffer of its own.
        let mut end = i;
        let mut used = 0u64;
        while end < reads.len() && used.next_multiple_of(ALIGN) + reads[end].1 <= STAGING {
            used = used.next_multiple_of(ALIGN) + reads[end].1;
            end += 1;
        }
        let own = (end == i).then(|| buffer(D3D12_HEAP_TYPE_READBACK, reads[i].1, D3D12_RESOURCE_STATE_COPY_DEST)).flatten();
        if end == i {
            end = i + 1;
            if own.is_none() {
                i = end;
                continue;
            }
        }
        let into = own.as_ref().unwrap_or(&s.staging);
        s.list.reset();
        let mut at = Vec::with_capacity(end - i);
        let mut offset = 0u64;
        for r in &reads[i..end] {
            offset = offset.next_multiple_of(ALIGN);
            // SAFETY: an open list; live buffers; ranges inside both.
            unsafe { s.list.list().CopyBufferRegion(into, offset, ring, r.0, r.1) };
            at.push(offset);
            offset += r.1;
        }
        s.list.close();
        host.execute(&[&s.list]);
        let mut data = std::ptr::null_mut();
        let range = D3D12_RANGE { Begin: 0, End: offset as usize };
        // SAFETY: the list was waited for; the mapping spans its copies.
        if unsafe { into.Map(0, Some(&range), Some(&mut data)) }.is_ok() && !data.is_null() {
            for (r, &o) in reads[i..end].iter().zip(&at) {
                // SAFETY: inside the mapped range.
                let bytes = unsafe { std::slice::from_raw_parts(data.cast::<u8>().add(o as usize), r.1 as usize) }.to_vec();
                send(Job::Write(r.2.clone(), r.3, bytes));
                done += 1;
            }
            // SAFETY: mapped above; nothing written.
            unsafe { into.Unmap(0, Some(&D3D12_RANGE { Begin: 0, End: 0 })) };
        }
        i = end;
    }
    done
}

/// The constants' title bytes of frame `f`'s executions, as raw files.
/// A frame's constants as the title had them at the bind and at the
/// submission: one file, `f<frame>-consts.bin`, each range a line of
/// `packs.txt` as a chunk's copies are ([`write_chunks`]).
fn constant_files(folder: &Path, f: &Frame) {
    use std::fmt::Write;
    let pack = format!("f{}-consts.bin", f.frame);
    let (mut bytes, mut lines) = (Vec::new(), String::new());
    let mut put = |name: String, b: &[u8]| {
        let _ = writeln!(lines, "{name} {pack} {} {}", bytes.len(), b.len());
        bytes.extend_from_slice(b);
    };
    for e in &f.execs {
        for (k, c) in e.consts.iter().enumerate() {
            if !c.bind.is_empty() {
                put(format!("f{}-e{}-c{k}-bind.bin", e.frame, e.id), &c.bind);
            }
            if let Some(s) = &c.submit {
                put(format!("f{}-e{}-c{k}-submit.bin", e.frame, e.id), s);
            }
        }
    }
    if !bytes.is_empty() {
        send(Job::Write(folder.join(&pack), None, bytes));
        send(Job::Append(folder.join("packs.txt"), lines));
    }
}

/// The index's text for `frames`. `valid`: for the ring, whether a copy at
/// a stream position is still there; `dropped`: for the toggle, the frames
/// (at recording) whose copies were dropped.
fn index_text(frames: &[Frame], kind: &str, why: &str, valid: Option<&dyn Fn(u64) -> bool>, dropped: &[u64]) -> String {
    use std::fmt::Write;
    let mut t = String::new();
    if !kind.is_empty() {
        let _ = writeln!(t, "# pass record: {kind}; {why}");
        let _ = writeln!(
            t,
            "# watched: {}",
            config().map_or(String::new(), |c| c
                .watch
                .iter()
                .map(|w| format!("{}{}", w.prefix, if w.textures { "" } else { ":c" }))
                .collect::<Vec<_>>()
                .join(" "))
        );
        let _ = writeln!(
            t,
            "# lines: frame <n> flips <ordinals> present <ordinal> host-present <ordinal>; exec <id> frame <n> submission \
             <ordinal> list-in-submission <k> list <id> pos <p> recorded-at-frame <n> program <stage:hash,...> what <command> \
             (a clear by the title: program clear:<title resource>, what its value); \
             copy (file <name>|same-as exec <id> place <place>|refused <why>) role in|out place <place> resource <title> \
             host <host texture> format <texture format> footprint <format> size <w>x<h>x<d> box <x>,<y>,<w>,<h> pitch <p> \
             rows <r> state <hex>; constants place <place> address <hex> bytes <kept> view <size> bind <file|-> submission \
             <file|-> card (<file>|- <why>); counted <program> <count> submissions <first>..<last>"
        );
        let _ = writeln!(
            t,
            "# files: a name that is no file of the folder is a line of packs.txt: <name> <file> <first byte> <bytes>, and \
             for a texture <box w> <box h> <footprint format> <pitch> <rows>"
        );
    }
    let name = |e: &Exec, d: &Dest, tail: String| -> String {
        let there = match (d, valid) {
            (Dest::Ring { pos, .. }, Some(v)) => v(*pos),
            // Recorded for continuous recording that ended before its list's
            // submission: never written.
            (Dest::Pool { .. }, Some(_)) => false,
            _ => true,
        };
        let dropped_here = dropped.contains(&e.record_frame);
        if dropped_here {
            "- dropped (the frame's copies were dropped)".to_owned()
        } else if there {
            format!("f{}-{tail}", e.frame)
        } else {
            "- lost (overwritten in the ring, or recorded for continuous recording that had ended)".to_owned()
        }
    };
    for f in frames {
        let flips: Vec<String> = f.flips.iter().map(u64::to_string).collect();
        let _ = writeln!(
            t,
            "frame {} flips {} present {} host-present {}",
            f.frame,
            if flips.is_empty() { "-".to_owned() } else { flips.join(",") },
            f.present.map_or("-".to_owned(), |o| o.to_string()),
            f.host_present.map_or("-".to_owned(), |o| o.to_string()),
        );
        let mut execs: Vec<&Exec> = f.execs.iter().collect();
        execs.sort_by_key(|e| (e.submission, e.in_submission, e.pos));
        for e in execs {
            let _ = writeln!(
                t,
                "exec {} frame {} submission {} list-in-submission {} list {} pos {} recorded-at-frame {} program {} what {}",
                e.id, e.frame, e.submission, e.in_submission, e.list, e.pos, e.record_frame, e.program, e.what
            );
            for c in &e.copies {
                let file = match &c.outcome {
                    Outcome::Copied(d) => {
                        let n = name(e, d, c.tail(e.id));
                        if n.starts_with('-') { n } else { format!("file {n}") }
                    }
                    Outcome::Same(x, p) => format!("same-as exec {x} place {p}"),
                    Outcome::Refused(why) => format!("refused {why}"),
                };
                let _ = writeln!(
                    t,
                    "  copy {file} role {} place {} resource {:#x} host {:#x} format {} footprint {} size {}x{}x{} box {},{},{},{} \
                     pitch {} rows {} state {:#x}",
                    c.role,
                    c.place,
                    c.resource,
                    c.host,
                    c.format,
                    c.footprint,
                    c.size[0],
                    c.size[1],
                    c.size[2],
                    c.boxed[0],
                    c.boxed[1],
                    c.boxed[2],
                    c.boxed[3],
                    c.pitch,
                    c.rows,
                    c.state,
                );
            }
            for (k, c) in e.consts.iter().enumerate() {
                let card = match &c.card {
                    Ok(d) => name(e, d, format!("e{}-c{k}-card.bin", e.id)),
                    Err(why) => format!("- {why}"),
                };
                let _ = writeln!(
                    t,
                    "  constants place {} address {:#x} bytes {} view {} bind {} submission {} card {card}",
                    c.place,
                    c.address,
                    c.size,
                    c.view,
                    if c.bind.is_empty() { "- (not readable)".to_owned() } else { format!("f{}-e{}-c{k}-bind.bin", e.frame, e.id) },
                    if c.submit.is_some() { format!("f{}-e{}-c{k}-submit.bin", e.frame, e.id) } else { "- (not readable)".to_owned() },
                );
            }
        }
        for (program, n, first, last) in &f.counted {
            let _ = writeln!(t, "counted {program} {n} submissions {first}..{last}");
        }
    }
    t
}

// ----------------------------------------------------------------------------
// The toggle

struct Session {
    folder: PathBuf,
    first: u64,
}

static SESSION: Mutex<Option<Session>> = Mutex::new(None);
static SESSION_WRITTEN: AtomicU64 = AtomicU64::new(0);
