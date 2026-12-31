/// A host command list, recorded from allocators of the threads that open
/// it (`crate::allocators`).
pub(crate) struct HostList {
    raw: ID3D12GraphicsCommandList,
    /// The same list as `ID3D12GraphicsCommandList7`, for its `Barrier`
    /// (`crate::barriers`): cast once when the list is made.
    raw7: ID3D12GraphicsCommandList7,
    /// The pipeline of the last mesh draw while nothing but another's state was recorded behind it, else 0; whether it is
    /// still bound; whether the rest pipeline waits for something else to be recorded, as asked when the list was opened
    /// (`crate::mesh_rest`, `late`); and the different mesh pipelines since something else was recorded.
    mesh_last: std::sync::atomic::AtomicUsize,
    mesh_bound: std::sync::atomic::AtomicBool,
    mesh_late: std::sync::atomic::AtomicBool,
    mesh_row: Mutex<Vec<usize>>,
    /// Work for submission time, in recorded order.
    deferred: Mutex<Deferred>,
    /// Copies the list holds (`Deferred::copies_held`), each at the place
    /// its address falls on, 0 for none: [`HostList::hold_copy`] of one of
    /// them returns with no lock. Written with `deferred` locked, and
    /// emptied with it ([`HostList::clear`]), so a copy found here is held.
    held_lately: [std::sync::atomic::AtomicUsize; HELD_LATELY],
    /// Upload memory for data the list's draws make (expanded vertices),
    /// reused after a reset.
    scratch: Mutex<Scratch>,
    /// The title textures the list names, by host copy: by a use of a
    /// command of the title's ([`HostList::uses`]) or by a barrier of the
    /// title's ([`HostList::stated`]). The list moves none of them itself
    /// (`crate::barriers`): what it reads and writes is for the order
    /// between the host queues ([`Touch`]). Holding the copies keeps every
    /// texture the list names alive until it is reset, even if the title
    /// releases the resource first.
    named: Mutex<FastMap<usize, Named>>,
    /// The layouts the list's title barriers leave their textures in, in
    /// recorded order: host copy, subresource range, host layout. Applied
    /// to the textures when the list is submitted
    /// ([`HostList::layouts_submitted`]).
    entries: Mutex<Vec<(std::sync::Arc<crate::resource::HostTexture>, [u32; 6], u32)>>,
    /// The textures of the layer's own that the list has out of their
    /// resting state now, each with the state it is in
    /// ([`HostList::own_use`]): back there before the list closes.
    away: Mutex<Vec<(std::sync::Arc<crate::resource::HostTexture>, u32)>>,
    /// The twins of depth textures the list's commands name
    /// ([`HostList::holds_twin`]), by twin.
    twins: Mutex<FastMap<usize, std::sync::Arc<crate::resource::Twin>>>,
    /// The pass that draws a depth plane's twin into the plane was
    /// recorded and left the list with its own heap, graphics root
    /// signature, pipeline, target, viewport, scissor and topology
    /// ([`HostList::pass_state_left`]).
    pass_state: std::sync::atomic::AtomicBool,
    /// geneva (overhead, 2026-12-11): a barrier (or something that ends the clamp's blocks) was
    /// recorded since the list was cleared ([`HostList::clamp_blocks_end`]); a list with no work
    /// and no barrier is not sent with `skip_empty_lists=1`.
    barriered: std::sync::atomic::AtomicBool,
    /// geneva: which of the title's steps that `crate::turns` orders the list holds work of, since it was cleared.
    of_steps: std::sync::atomic::AtomicU8,
    /// geneva (`crate::slices`): the depth textures that are owed what a program left in their twins, and whether there
    /// are any; and what the list copied into depth textures.
    twins_owed: std::sync::Mutex<Vec<TwinDue>>,
    any_due: std::sync::atomic::AtomicBool,
    /// geneva (28 Dec 2026, `crate::slices::spared`): what may be taken out of the recording as it is sent, and whether
    /// there is any.
    spares: std::sync::Mutex<Vec<SpareDepth>>,
    any_spare: std::sync::atomic::AtomicBool,
    slices_copied: std::sync::Mutex<Vec<(usize, u32)>>,
    /// geneva (28 Dec 2026, `crate::slices`): the depth textures whose stencil plane's twin is still to be given what the plane holds,
    /// and whether there are any.
    stencils_owed: std::sync::Mutex<Vec<TwinDue>>,
    any_stencil: std::sync::atomic::AtomicBool,
    /// geneva: the kind of its D3D12 list, its prelude's and the one's behind it
    /// (`crate::allocators`: DIRECT, or COMPUTE with `crate::queues::true_compute`).
    kind: usize,
    /// geneva (`clamp_ahead`, `crate::indirect::ahead_on`): whether a command recorded since
    /// the list was cleared may have written memory; the blocks of records clamped ahead of the
    /// list and their passes; and the list they go to, and whether it is recorded and runs with
    /// this one.
    stored: std::sync::atomic::AtomicU8,
    /// Where it is known: the title memory they may have written ([`HostList::stored_in`]).
    stored_at: Mutex<Vec<(u64, u64)>>,
    /// The same behind a program that picks its views from the heap, from which on `stored` says that it may be anywhere:
    /// for the order of lists alone (`Stores`).
    stored_late: Mutex<Vec<(u64, u64)>>,
    /// geneva (29 Dec 2026): what its commands use of the fed heap ([`HostList::uses_fed`]).
    fed: FedUses,
    /// (With `crate::indirect::together` the passes stay here for the submission, and with them where their budget is.)
    ahead: Mutex<(Vec<crate::indirect::Block>, Vec<crate::indirect::Pass>, u64)>,
    ahead_list: OnceLock<Option<ID3D12GraphicsCommandList>>,
    /// The timestamps of `ahead_list`'s recording, until it is sent (`crate::cardzones::layer_taken`).
    ahead_zone: Mutex<Option<crate::cardzones::Layer>>,
    ahead_runs: std::sync::atomic::AtomicBool,
    /// geneva (`crate::plain`), since the list was cleared: whether a wait was recorded (bit 0), one
    /// behind something that may have stored (bit 1), and one where it is not known what (bit 2); how often constants were copied on the card
    /// ([`HostList::card_constants_at`]); and the triangles made ahead of the list.
    waits: std::sync::atomic::AtomicU8,
    constants_copied: std::sync::atomic::AtomicU32,
    plain: Mutex<crate::plain::Passes>,
    /// How often the last use of a texture the list names changed
    /// ([`HostList::uses_key`]), and how often to one that writes it
    /// ([`HostList::texture_writes`]).
    uses_changed: std::sync::atomic::AtomicU64,
    texture_writes: std::sync::atomic::AtomicU64,
    /// The list that runs just before this one with the fills done on the
    /// card ([`fill_late`]), made when the list first has such fills:
    /// most lists never have one.
    prelude: OnceLock<Option<ID3D12GraphicsCommandList>>,
    /// For `crate::copyback`: the list that runs behind the submission
    /// this list ends, copying the textures read through readback buffers
    /// that it wrote, made when it is first needed.
    behind: OnceLock<Option<ID3D12GraphicsCommandList>>,
    /// The leases of the allocators the list, its prelude and its list
    /// behind were last recorded from ([`LEASE_LIST`], [`LEASE_PRELUDE`],
    /// [`LEASE_BEHIND`]), held until that recording is done with: the list
    /// is opened again, given back ([`HostList::release`]) or dropped. The
    /// list's is `None` once given back: it holds nothing to run then.
    leases: Mutex<[Option<crate::allocators::Lease>; 4]>,
    /// The pipelines the list binds, for reports of slow submissions.
    pipelines: Mutex<std::collections::BTreeSet<String>>,
    /// The work its indirect executions may still do (`indirect`): a
    /// shader-writable word, zeroed when the list is submitted, and after
    /// it what the clamp notes about mesh records. In memory the CPU maps:
    /// the buffer, where the list's words are mapped, and from which byte of
    /// the buffer on ([`budget_words`]).
    budget: OnceLock<Option<(ID3D12Resource, usize, u64)>>,
    /// The same words in the card's own memory ([`card_budget`]), which the
    /// clamp uses instead when there is one: zeroed in the list before its
    /// first clamp, its notes copied to `budget` when the list closes.
    card_budget: OnceLock<Option<ID3D12Resource>>,
    /// Device-local scratch buffer for clamped indirect arguments (`indirect`),
    /// grown to the largest indirect execution recorded on the list.
    indirect_args: Mutex<Option<(ID3D12Resource, u64)>>,
    /// A device-local buffer constant buffer views of the list read, filled by copies on the card ([`HostList::card_constants`]):
    /// the buffer, the bytes used, and whether it is in the constant buffer
    /// state (it decays to the common state when a submission has run).
    card_constants: Mutex<Option<(ID3D12Resource, u64, bool)>>,
    /// What those copies read: the host copy (its pointer) and the title
    /// addresses (from, to), for the order between the host queues
    /// ([`Touch`]).
    card_reads: Mutex<Vec<(usize, usize, usize)>>,
    /// What the title's list holds that this host list does not show, as
    /// [`Repeat`] bits; set when a submission takes it ([`HostList::mark`]).
    repeat: std::sync::atomic::AtomicU8,
    /// With [`fill_late`]: fills of this submission done on the card, in its
    /// prelude: the scratch chunk and the offset in it, the host copy and
    /// the offset in its buffer, the bytes.
    card_fills: Mutex<Vec<(ID3D12Resource, u64, std::sync::Arc<crate::shadow::Shadow>, u64, u64)>>,
    /// With [`copy_late`]: the ranges of host copies this submission's
    /// card copies write (copy, address, bytes), declared as shaders'
    /// writes are (`Step::GpuWrite`) so that the flight's landing puts
    /// them into title memory. Set anew at each submission of the list.
    card_declared: Mutex<Vec<(std::sync::Arc<crate::shadow::Shadow>, usize, usize)>>,
    /// With [`refresh_late`]: the ranges of host copies this submission's
    /// card copies write from another copy (copy, address, bytes, the
    /// other copy), kept closed until the flight lands ([`Closed`]). Set
    /// anew at each submission of the list.
    card_closed: Mutex<Vec<(std::sync::Arc<crate::shadow::Shadow>, usize, usize, std::sync::Arc<crate::shadow::Shadow>)>>,
    /// The list's number ([`fresh_id`]), taken anew at every reset: two
    /// equal ones are the same list with no reset between.
    id: std::sync::atomic::AtomicU64,
    /// Its number for the card's own marks (`crate::marks`), 0 for none.
    mark: std::sync::atomic::AtomicU32,
    /// Moved wherever `Deferred::refreshed` is emptied while the list
    /// records: with [`HostList::id`], [`HostList::refresh_key`].
    refresh_epoch: std::sync::atomic::AtomicU64,
    /// Counts the list in [`ALIVE`] while it lives.
    _alive: Counted,
    /// The title's occlusion queries recorded into it (`crate::query`).
    queries: crate::query::OnList,
    /// Its timestamps of the card's clock, for the profiler's zones
    /// (`crate::cardzones`).
    pub(crate) zones: crate::cardzones::OnList,
    /// geneva: its pipeline statistics query (`crate::pipestats`, `pipe_stats`).
    pub(crate) stats: crate::pipestats::OnList,
    /// The texts of the markers `note_op` and `note_program` set, in order
    /// (for device-removed data without marker texts), with the host GPU
    /// range a copy reads. Shared with [`NOTE_BOOKS`] (with device-removed
    /// data on), so a removal found with no list at hand still reads them.
    notes: std::sync::Arc<Mutex<Vec<Note>>>,
    /// How many of the title's draws and dispatches it was asked to note since it was opened ([`dred_labels_only`]).
    labelled: AtomicU32,
    /// Mesh draws of the recording left to the mesh stage behind what the list stored ([`crate::plain`]).
    pub(crate) left_behind: AtomicU32,
    /// With `gpu_timing`: a GPU timestamp before each noted command
    /// and at the end, and where they are read back.
    #[cfg(feature = "diagnostics")]
    stamps: OnceLock<Option<(ID3D12QueryHeap, ID3D12Resource)>>,
    /// What `crate::barriers` keeps of the list's draws and barrier calls
    /// (`crate::barriers::Marks`).
    #[cfg(feature = "diagnostics")]
    barrier_marks: Mutex<crate::barriers::Marks>,
    /// geneva (2026-12-11, `list_times`): a timestamp at the list's close and the mapped
    /// read-back word it is resolved into ([`HostList::end_stamp`], [`list_time`]).
    end_stamp: OnceLock<Option<(ID3D12QueryHeap, ID3D12Resource, usize)>>,
    /// geneva (2026-12-11, `command_times`): a timestamp after each dispatch and indirect
    /// execution, with what it ran ([`HostList::stamp_command`], [`command_times`]).
    cmd_stamps: Mutex<CmdStamps>,
}

/// The stamps of [`HostList::cmd_stamps`]: the query heap and mapped read-back buffer (made at the
/// list's first stamp), the stamps written in this recording and what each followed.
#[derive(Default)]
struct CmdStamps {
    made: Option<(ID3D12QueryHeap, ID3D12Resource, usize)>,
    labels: Vec<String>,
}

/// The most command stamps of one recording of a list.
const CMD_STAMPS: u32 = 1024;

/// geneva (2026-12-11): `command_times=<ms>`: with [`list_times`] on, each dispatch and
/// indirect execution is followed by a timestamp; at landing a command whose time from the stamp
/// before it (the previous command's, or the previous list's end) is `<ms>` or more is named
/// (warnings, the first 600). Off when not set.
fn command_times() -> Option<f64> {
    static MS: OnceLock<Option<f64>> = OnceLock::new();
    *MS.get_or_init(|| {
        let ms = larp_core::config::active().command_times.filter(|&m| m > 0.0);
        tracing::info!(?ms, "commands this long or longer on the card are named (command_times; off when not set)");
        ms
    })
}

impl HostList {
    /// [`command_times`]: a timestamp after the command just recorded, which ran `what`.
    pub(crate) fn stamp_command(&self, what: impl FnOnce() -> String) {
        if command_times().is_none() || list_times().is_none() {
            return;
        }
        let mut s = self.cmd_stamps.lock().unwrap_or_else(|e| e.into_inner());
        if s.labels.len() as u32 >= CMD_STAMPS {
            return;
        }
        if s.made.is_none() {
            s.made = make_stamps(CMD_STAMPS);
        }
        let Some((heap, _, _)) = &s.made else { return };
        let at = s.labels.len() as u32;
        // SAFETY: an open list and our query heap.
        unsafe { self.list().EndQuery(heap, D3D12_QUERY_TYPE_TIMESTAMP, at) };
        s.labels.push(what());
    }
}

/// geneva (2026-12-11): `list_times=<ms>`: each host list writes the card's clock at its
/// close; at landing the time from the previous list's stamp to this one's is the list's time on
/// the card (the card runs the lists back to back), and lists of `<ms>` or more are named with
/// their pipelines (warnings, the first 400). Off when not set.
fn list_times() -> Option<f64> {
    static MS: OnceLock<Option<f64>> = OnceLock::new();
    *MS.get_or_init(|| {
        let ms = larp_core::config::active().list_times.filter(|&m| m > 0.0);
        tracing::info!(?ms, "host lists this long or longer on the card are named (list_times; off when not set)");
        ms
    })
}

/// A timestamp query heap of one and a mapped read-back buffer for it ([`HostList::end_stamp`]);
/// `None` (the list goes untimed) if either cannot be made.
fn make_end_stamp() -> Option<(ID3D12QueryHeap, ID3D12Resource, usize)> {
    make_stamps(1)
}

/// A timestamp query heap of `count` and a mapped read-back buffer for it, zeroed.
fn make_stamps(count: u32) -> Option<(ID3D12QueryHeap, ID3D12Resource, usize)> {
    let device = &host()?.device;
    let mut heap: Option<ID3D12QueryHeap> = None;
    let mut back: Option<ID3D12Resource> = None;
    let readback = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_READBACK, ..Default::default() };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: (u64::from(count) * 8).max(256),
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        ..Default::default()
    };
    // SAFETY: plain object creation and a mapping of our own read-back buffer, kept for its life.
    unsafe {
        device
            .CreateQueryHeap(&D3D12_QUERY_HEAP_DESC { Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP, Count: count, NodeMask: 0 }, &mut heap)
            .ok()?;
        device
            .CreateCommittedResource(&readback, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COPY_DEST, None, &mut back)
            .ok()?;
        let back = back?;
        let mut data: *mut std::ffi::c_void = std::ptr::null_mut();
        back.Map(0, None, Some(&mut data)).ok()?;
        if data.is_null() {
            return None;
        }
        std::ptr::write_bytes(data.cast::<u8>(), 0, count as usize * 8);
        Some((heap?, back, data as usize))
    }
}

/// [`list_times`]: the landed `list` of submission `number` (its place `n` in it): its time on the
/// card from the stamp of the list landed before it.
fn list_time(list: &HostList, number: u64, n: usize) {
    use std::sync::atomic::AtomicU64;
    static LAST: AtomicU64 = AtomicU64::new(0);
    static SAID: AtomicU64 = AtomicU64::new(0);
    static FREQ: OnceLock<u64> = OnceLock::new();
    let Some(limit) = list_times() else { return };
    let Some(Some((_, _, mapped))) = list.end_stamp.get() else { return };
    // SAFETY: a persistently mapped read-back buffer of ours, resolved by the landed list.
    let stamp = unsafe { std::ptr::read_volatile(*mapped as *const u64) };
    // (A list not run this time, left out at its submission, holds an older stamp: passed over.)
    let last = LAST.load(Ordering::Relaxed);
    if stamp <= last {
        return;
    }
    LAST.store(stamp, Ordering::Relaxed);
    let freq = *FREQ.get_or_init(|| {
        host().and_then(|h| unsafe { h.queues[crate::queues::GRAPHICS].GetTimestampFrequency() }.ok()).unwrap_or(1).max(1)
    });
    // [`command_times`]: each command from the stamp before it.
    if let Some(each) = command_times() {
        static SAID_COMMANDS: AtomicU64 = AtomicU64::new(0);
        let s = list.cmd_stamps.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((_, _, at)) = &s.made {
            let mut prev = last;
            for (i, what) in s.labels.iter().enumerate() {
                // SAFETY: the mapped read-back buffer holds CMD_STAMPS stamps; `i` is below.
                let t = unsafe { std::ptr::read_volatile((*at as *const u64).add(i)) };
                if prev != 0 && t > prev && t <= stamp {
                    let ms = (t - prev) as f64 * 1e3 / freq as f64;
                    times_add(false, what, ms);
                    if ms >= each.max(50.0) && SAID_COMMANDS.fetch_add(1, Ordering::Relaxed) < 200 {
                        tracing::warn!("slow command on the card: {ms:.1} ms, submission {number}, list {n}, command {i}: {what}");
                    }
                }
                if t > prev && t <= stamp {
                    prev = t;
                }
            }
        }
    }
    if last == 0 {
        return;
    }
    let ms = (stamp - last) as f64 * 1e3 / freq as f64;
    let pipelines = list.pipelines.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let key = if pipelines.is_empty() {
        "(no pipeline: a gap or the layer's own work)".to_owned()
    } else {
        let mut k: Vec<&String> = pipelines.iter().take(6).collect();
        k.sort();
        let more = pipelines.len().saturating_sub(6);
        format!("{}{}", k.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(" "), if more > 0 { format!(" +{more}") } else { String::new() })
    };
    times_add(true, &key, ms);
    if ms >= limit.max(200.0) && SAID.fetch_add(1, Ordering::Relaxed) < 100 {
        tracing::warn!("slow list on the card: {ms:.1} ms, submission {number}, list {n}: pipelines {pipelines:?}");
    }
    times_flush();
}

/// geneva (2026-12-11): [`list_times`] / [`command_times`] summed by list (its pipelines) and by
/// command (its program, without the group counts) since the last summary.
struct Times {
    since: std::time::Instant,
    lists: std::collections::HashMap<String, (u64, f64, f64)>,
    commands: std::collections::HashMap<String, (u64, f64, f64)>,
    lists_ms: f64,
}


fn times_add(list: bool, what: &str, ms: f64) {
    let mut t = RUNTIME.times.lock().unwrap_or_else(|e| e.into_inner());
    let t = t.get_or_insert_with(|| Times {
        since: std::time::Instant::now(),
        lists: Default::default(),
        commands: Default::default(),
        lists_ms: 0.0,
    });
    // (a dispatch's group counts left out of its key: "dispatch 8x5x1 [compute ...]")
    let key = if !list && what.starts_with("dispatch ") {
        match what.find(" [") {
            Some(at) => format!("dispatch{}", &what[at..]),
            None => what.to_owned(),
        }
    } else {
        what.to_owned()
    };
    let map = if list { &mut t.lists } else { &mut t.commands };
    if !map.contains_key(&key) && map.len() >= 20_000 {
        return;
    }
    let e = map.entry(key).or_insert((0, 0.0, 0.0));
    e.0 += 1;
    e.1 += ms;
    e.2 = e.2.max(ms);
    if list {
        t.lists_ms += ms;
    }
}

/// Every 5 s: the card's time by list and by command since the last summary, heaviest first
/// (each: ms a second of the window, count, longest), and the window's total by list.
fn times_flush() {
    let mut g = RUNTIME.times.lock().unwrap_or_else(|e| e.into_inner());
    let Some(t) = g.as_mut() else { return };
    let secs = t.since.elapsed().as_secs_f64();
    if secs < 5.0 {
        return;
    }
    let top = |m: &std::collections::HashMap<String, (u64, f64, f64)>, n: usize| -> String {
        let mut v: Vec<(&String, &(u64, f64, f64))> = m.iter().collect();
        v.sort_by(|a, b| b.1.1.total_cmp(&a.1.1));
        v.iter()
            .take(n)
            .map(|(k, (c, sum, most))| format!("{:.1} ms/s x{} max {:.1}: {}", sum / secs, c, most, k))
            .collect::<Vec<_>>()
            .join(" | ")
    };
    tracing::warn!(
        "card time by list over {secs:.1} s: {:.1} ms a second in all; heaviest: {}",
        t.lists_ms / secs,
        top(&t.lists, 14)
    );
    if !t.commands.is_empty() {
        tracing::warn!("card time by command over {secs:.1} s, heaviest: {}", top(&t.commands, 30));
    }
    *g = None;
}

