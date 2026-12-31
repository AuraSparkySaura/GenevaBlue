// One process owns one device and its submission history. Pools and callbacks
// may be used before the first device request, so initialization is allocation-free.
// A field lock protects only its own value. There is no runtime-wide lock.
pub(crate) struct Runtime {
    /// What the runtime does when the host GPU fails for good: report it like a
    /// crash and end the run. The console has no such state, and carrying on
    /// draws nothing at seconds per frame.
    on_failure: OnceLock<fn(&str) -> !>,
    /// What the runtime prints with the diagnostics report, after the GPU side's
    /// lines (`larp-hle`: the storage module's counts, the settings
    /// manager's update), in the order they were added.
    on_report: Mutex<Vec<fn()>>,
    /// What the runtime prints with each report in every build, release too
    /// (`larp-hle` gameinput's line).
    on_every_report: OnceLock<fn()>,
    /// What each of the layer's threads that does a frame's work beside the
    /// title's threads calls first (`larp-hle`'s placement: binds it where
    /// the title's threads run).
    on_frame_thread: OnceLock<fn()>,
    card_work: Mutex<Option<CardWork>>,
    /// Since the last frame-rate line, of our own passes over copies in the
    /// card's memory: hash passes after ranges were sent up, the pieces they
    /// hashed, and compare passes after the lists.
    card_passes: [std::sync::atomic::AtomicU64; 3],
    presents_ahead: Mutex<Option<PresentsAhead>>,
    /// Of the preparing: title memory copies (microseconds, bytes), since the
    /// last frame-rate line.
    pub(crate) preparing: [std::sync::atomic::AtomicU64; 2],
    /// Host buffers made since the start, as (count, bytes): in the upload heap
    /// (staging, list scratch), shared with the processor (host copies of title
    /// memory) and the graphics card's own (indirect arguments, twins' copies).
    /// For the memory line: against what is alive, they show what was let go.
    pub(crate) made: [std::sync::atomic::AtomicU64; 6],
    /// What of that is alive now, for the memory line (`MADE` counts what was
    /// ever made: 42,607 upload buffers, 77.9 GB, in five minutes of one run,
    /// and nothing said how many were alive): host lists; the lists' scratch
    /// chunks and their bytes; of those, the chunks no list holds (kept for the
    /// next list, [`Spare`]) and their bytes; chunks taken from those kept
    /// instead of made, since the start; and the lists' other upload buffers
    /// (texture data copied from buffers, scratch too big for a chunk) and
    /// their bytes.
    pub(crate) alive: [std::sync::atomic::AtomicU64; 8],
    /// About host lists, for the memory line: lists made by the host since the
    /// start; preludes made (a list's second list, for its prelude or its list
    /// behind, made when it first needs one, [`HostList::prelude`]); and, in
    /// diagnostics builds, the bytes the process's private memory grew by while
    /// lists were being made
    /// (what a list costs: host objects with the driver's command memory; 631
    /// lists were alive in one run, each with a prelude it may never use).
    /// Then the lists alive that were never reset since they were made: the
    /// host sides of title lists the title made and has not used (a host list
    /// cost 0.68 MB of private memory in one run: 431 MB for the 632 the title
    /// makes at its start).
    pub(crate) lists: [std::sync::atomic::AtomicU64; 4],
    /// Host objects the title let go of while a submission may still use them
    /// (a texture its descriptors name, a descriptor slot's old resource), by
    /// the submission count they wait for. The title's descriptor writes and
    /// releases reach the host at once, from its own threads, while the host
    /// runs a submission: freeing there is a GPU page fault on the freed
    /// texture (a device hang).
    retired: Mutex<std::collections::VecDeque<RetiredAt>>,
    /// Submissions started and finished (waited for).
    started: std::sync::atomic::AtomicU64,
    finished: std::sync::atomic::AtomicU64,
    /// When `finished` last moved ([`now_us`]): at a loss, how long the card had been standing.
    finished_at: std::sync::atomic::AtomicU64,
    small_lists: Mutex<Vec<SmallList>>,
    copy_lists: Mutex<Vec<CopyList>>,
    /// Copies were sent to the copy queue ([`Host::copy_send`]) that its fence
    /// is not yet signalled behind: signalled where the next host submission's
    /// queue goes behind them ([`Host::behind_copies`]).
    copies_unsignalled: std::sync::atomic::AtomicBool,
    /// Since the last frame line: host submissions whose queue was to go behind
    /// copies of the copy queue it was not behind yet ([`Host::behind_copies`]),
    /// and of them those for which the copy queue had not reached them (a wait
    /// was put on the queue).
    copy_waits: [std::sync::atomic::AtomicU64; 2],
    /// Since the last frame line: per [`CopyClass`], the copies the copy queue
    /// was sent and their bytes; then its lists (each an `ExecuteCommandLists`
    /// call of its own) and its fence signals.
    copy_counts: [std::sync::atomic::AtomicU64; 2 * COPY_CLASSES + 2],
    /// Since the last frame-rate line: title buffer copies done on the card
    /// ([`copy_late`]), and their bytes; such copies left to the settle;
    /// refreshes followed by card copies ([`refresh_late`]), and the bytes;
    /// such refreshes left to the settle; steps taken off the plan after the
    /// asking ([`recheck_plan`]), and the waits that made (microseconds); card
    /// copies of a title buffer copy's bytes into other copies over its
    /// destination; refreshes so followed of copies not in the card's memory.
    card_order: [std::sync::atomic::AtomicU64; 10],
    /// Since the last frame-rate line, [`recheck_plan`]: steps taken off the
    /// plan by kind (a title buffer copy, a refresh, a fill) and why their
    /// source counted as written under the flights' writes (`Shadow::stale_why`:
    /// the memory not write-watched, the asking not covering it, a page of it
    /// written since the copy took it), at `kind * 3 + why`.
    recheck: [std::sync::atomic::AtomicU64; 9],
    /// Indirect mesh dispatches since the last frame line: the largest group
    /// count a record asked for, and the groups asked in all (from the lists'
    /// budget buffers, a run late).
    mesh_groups: [std::sync::atomic::AtomicU64; 2],
    /// The indirect budget the lists spent since the last frame line (a run
    /// late, as [`MESH_GROUPS`]): the most one list's run spent, and the runs
    /// that spent all of it (their later records ran empty).
    budget_spent: [std::sync::atomic::AtomicU64; 2],
    /// What the clamp noted about the records it bounded (budget words 5 and
    /// 6, taken as [`MESH_GROUPS`] is): those whose counts it changed, and
    /// all.
    clamp_notes: [std::sync::atomic::AtomicU64; 2],
    /// The window the swap chain shows the picture in; 0 before there is one.
    shown_in: std::sync::atomic::AtomicUsize,
    arc_pairs: AtomicU64,
    arc_safe: AtomicU64,
    arc_relaxed: AtomicU64,
    times: Mutex<Option<Times>>,
    line: Mutex<Line>,
    /// Told when a flight joins [`LINE`] or it is poked.
    line_moved: std::sync::Condvar,
    /// Since the last frame-rate line: submissions sent without a wait;
    /// settles; settles by reason ([`WHY_SYNC`]..; 3, 9 and 11 unused);
    /// microseconds settles waited for the card; value waits met by a flight's
    /// bottom-of-pipe write; fence signals set behind flights.
    /// Then: the settles for title memory read, by what read it (a buffer
    /// copy, a fill of upload memory, another host copy).
    late_stats: [std::sync::atomic::AtomicU64; 18],
    /// Since the last frame-rate line: the microseconds settles waited for the
    /// card, by why they settled (the `WHY_` places).
    late_waited: [std::sync::atomic::AtomicU64; 11],
    /// Diagnostics, since the last frame-rate line: the settles for title
    /// memory read with the relay: settles, flights in the air
    /// when each began, flights still in the air when each ended, microseconds
    /// waited, microseconds of the relay's waits for fetches of card copies'
    /// pieces that ended meanwhile, settles that left nothing in the air (the
    /// card had nothing of ours queued when the submission went on preparing).
    /// Then the settles made for the sweep (test flag `sweep_waits`) and their
    /// microseconds. Then, of the settling submissions' steps, those before
    /// the first that the flights block (which could be done while waiting),
    /// and all of them.
    #[cfg(feature = "diagnostics")]
    read_settles: [std::sync::atomic::AtomicU64; 10],
    /// Diagnostics, since the last frame-rate line: the first step of a
    /// settling submission that the flights block, by kind: a fill of upload
    /// memory whose bytes only one host copy's shaders may write (so a copy on
    /// the card, behind the flights, would read them as the fill does after
    /// the settle), another fill, a title buffer copy, a read of ours, a
    /// refresh of a copy over bytes another copy's shaders write, a step of
    /// ours that may write title memory; then the bytes that step reads, and
    /// the bytes of the declared shader writes it meets.
    #[cfg(feature = "diagnostics")]
    read_first: [std::sync::atomic::AtomicU64; 8],
    /// What the flights in the air may write ([`Line`]'s `written` and
    /// `by_copy`) as they were last changed, written under the line's lock
    /// ([`in_air_changed`]): the recording threads ask at every constant view,
    /// and do not wait for the line or for each other.
    #[allow(clippy::type_complexity)]
    in_air: std::sync::RwLock<(Vec<(usize, usize)>, Vec<(usize, usize, usize)>)>,
    /// Since the last frame-rate line, with [`fill_late`]: fills done on the
    /// card, waits before a list for its fills' flights and their time
    /// (microseconds), fills that met a flight's writes when their submission
    /// began; the bytes the card copied, and the preludes that did.
    fill_late: [std::sync::atomic::AtomicU64; 6],
    /// Since the last frame-rate line: tables' constant views in the fed
    /// graphics heap read where they are, in the heap view
    /// (`crate::draw`'s `table_constants`).
    pub(crate) constants_in_place: std::sync::atomic::AtomicU64,
    /// Constant views whose bytes are in a buffer on the card
    /// (`crate::draw` `table_constants`, `root_view`). Tables' views of what
    /// flights write: bound where they are, copied for not lying on 256 bytes,
    /// copied for the view's room; the same three of memory the GPU owns; root
    /// views of memory the GPU owns not on 256 bytes, copied; of the tables'
    /// views not on 256 bytes, those whose title address is on 256 bytes and
    /// those inside a piece (`crate::pieces`); of the latter, those filled on
    /// the CPU from the piece's system copy (`crate::draw` `piece_constants`;
    /// not copied, so in neither count of copies), and those still copied on
    /// the card: of a piece a program was declared to write, with no scratch
    /// memory.
    pub(crate) card_constants: [std::sync::atomic::AtomicU64; 12],
    caption: Mutex<Caption>,
    /// geneva (Intel port, 2026-12-10): every host list's notes by the
    /// list's raw pointer, with device-removed data on. A removal found where
    /// no list is at hand (making a list for the copy queue, [`fail`]) passed
    /// no lists to [`Host::removal_data`], so the stopped list's markers read
    /// "no marker"; the report looks them up here instead.
    note_books: Mutex<Vec<(usize, std::sync::Weak<Mutex<Vec<Note>>>)>>,
    /// Since the last frame-rate line: flushes spread
    /// over threads, their wall time (us), their jobs (a copy each), the jobs'
    /// summed time, the longest job of each flush summed, and the time the
    /// submitting thread spent in jobs itself.
    wide_refresh: [std::sync::atomic::AtomicU64; 6],
    /// Diagnostics: the host textures a freed slot's host slot showed when it
    /// was made null with the slot still held back from the title's pool
    /// (`crate::descriptor::host`, `HostHeap::make_from`; `crate::slotfree`),
    /// by the object's address with what was said of it, from that null until
    /// the host destroys the texture ([`Gone`] under [`LET_GO_KEY`]). A card
    /// fault's dump has named destroyed textures of the sizes such nulls let
    /// go, read by a program half a minute after: the lines say whether the
    /// null is what ends the texture (who else holds it then), when the host
    /// destroys it, and whether a slot is made of it again in between
    /// ([`shown_after_let_go`]); named objects carry the null in their name,
    /// so a dump says whether its texture is one of these.
    #[cfg(feature = "diagnostics")]
    let_go: Mutex<Option<FastMap<usize, String>>>,
    #[cfg(feature = "diagnostics")]
    let_go_n: std::sync::atomic::AtomicUsize,
    /// Whether the swap chain was made to present without waiting for the
    /// screen's refresh and with tearing allowed (the system says it can:
    /// `DXGI_FEATURE_PRESENT_ALLOW_TEARING`). A present that names it goes to the
    /// screen when it is made, which a screen of variable refresh follows
    /// (G-SYNC, FreeSync); one that does not is held to the fixed refresh, in a
    /// window as on the whole screen. Set where the swap chain is made.
    tearing: std::sync::atomic::AtomicBool,
    /// [`now_ms`] as it was last moved ([`tick`]): at every submission, at
    /// every frame begun and every 100 ms by the thread that watches for stalls
    /// (`crate::stall`). 0: not moved yet. A host object is noted as used at
    /// every bind that names it (a run's profile: the clock was 4% of the
    /// recording threads' samples), for an idle time of seconds.
    coarse_ms: std::sync::atomic::AtomicU64,
    /// The lists' scratch memory (what draws read of constant buffer views
    /// filled at submission, root views not on a 256-byte line, made
    /// rectangles, replay tables) is in the card's memory, mapped for the CPU
    /// to write, where the host has such heaps.
    ///
    /// Upload memory is where vkd3d-proton chooses: in the card's memory
    /// through the large BAR, within a budget of a sixteenth of the card, as
    /// long as nothing was ever made in a GPU upload heap; from the first such
    /// buffer on (the walks' page directory, `crate::memory`, or windows with
    /// [`crate::shadow`]'s mapped windows) every upload buffer made is in the
    /// PC's memory ("UPLOAD_HEAP memory will not use ReBar memory because the
    /// game has allocated memory from the GPU_UPLOAD_HEAP in the past",
    /// `libs/vkd3d/memory.c`), and every draw's constants are read over the
    /// bus. A buffer asked for in a GPU upload heap is in the card's memory
    /// whatever was made before. The CPU only writes scratch memory (fills at
    /// submission, tables when recording); nothing reads it back.
    ///
    /// Scratch chunks made in the card's memory, and their bytes.
    pub(crate) scratch_on_card: [std::sync::atomic::AtomicU64; 2],
    /// Scratch chunks no list holds: the large ones, the small committed ones, the small ones kept for good
    /// (64 KiB, 256 KiB: [`spare_of`]).
    spare: Mutex<[Spare<Chunk>; 4]>,
    /// Since the last frame-rate line, with [`late`]: the most host lists
    /// waiting in [`Line::landed`] at once, and the longest time in
    /// microseconds from a flight's landing to the reset of its lists.
    land_stats: [std::sync::atomic::AtomicU64; 2],
    /// Told when something joins [`LINE`], for the thread that lands flights
    /// ([`late`]); [`LINE_MOVED`] stays the word for the thread that looks at
    /// what queues hold.
    relay_moved: std::sync::Condvar,
    /// Told when flights have landed ([`late`]): who waits for that looks
    /// again, and the lander ([`lander`]) takes their lists.
    line_landed: std::sync::Condvar,
    /// With [`late`], the order of what we put on the queue: the number of
    /// sends of changed ranges to copies in the card's memory so far
    /// (`Host::card_before`). Held from the taking of the ranges until their
    /// list is on the queue, and while a fetch of pieces goes to the queue: a
    /// fetch sent with the count at N ran behind sends 1..N and ahead of every
    /// later one.
    queue_order: Mutex<u64>,
    relay_fetch: Mutex<Option<FetchMark>>,
    /// Since the last frame-rate line, of the thread that lands flights
    /// ([`late`]): landings, flights landed, microseconds it waited for the
    /// card with nothing to land, microseconds it waited for fetches of card
    /// copies' pieces, microseconds of landing in all.
    relay_stats: [std::sync::atomic::AtomicU64; 5],
    /// Since the last frame-rate line, with [`inflight_fetch`]: pieces merged
    /// from the slots their flights fetched them to, their bytes, landings that
    /// went the old way because a plan's pieces overflowed the slots, and
    /// landings that fetched the old way (for any reason, overflow too).
    inflight_stats: [std::sync::atomic::AtomicU64; 4],
    /// Objects [`retire`] dropped at once (no submission was running) and
    /// kept until a running submission finished, since the start.
    retirements: [std::sync::atomic::AtomicU64; 2],
    /// What the layer did to the host's objects lately, newest last (sweeps
    /// that let host copies go, pipeline creations and trims): said
    /// once when the host device is removed ([`log_removal_context`]), with
    /// what the submitting thread and the pipeline workers were doing at that
    /// moment. A device the driver removes "internally" names no command, and
    /// the pass that happens to notice first names only the view it was at:
    /// the three such losses, in three runs, each came within 5 ms of a
    /// pipeline creation that no line of the log tied to them.
    trail: Mutex<std::collections::VecDeque<(u64, u32, String)>>,
    /// What the submitting thread is doing (0 nothing: between submissions,
    /// 1 preparing one, 2 waiting for the card to run it, 3 copying back what
    /// it wrote), the lists of that submission, and since when ([`now_us`]).
    submitting: [std::sync::atomic::AtomicU64; 3],
    /// Time spent in submissions since the last frame-rate line, in
    /// microseconds: preparing them on the CPU (title memory copies, texture
    /// detiling), then waiting for the GPU.
    submission_us: [std::sync::atomic::AtomicU64; 2],
    /// After submissions: shader-written ranges compared and copied back into
    /// title memory (microseconds, bytes that differed), since the last
    /// frame-rate line.
    copy_back: [std::sync::atomic::AtomicU64; 2],
    /// The card's clock, for the frame line of every run, in microseconds since
    /// the last one: how long the card had nothing of ours queued on either
    /// host queue; how much of that while the thread that holds the submission
    /// lock was working (the card idle behind us: preparing and copying back
    /// are done with the card standing); how long that thread stood waiting for
    /// the card; how long both host queues had something of ours to run with
    /// neither standing at a wait for the other (the card could run both); and
    /// per queue how long it stood at a wait for the other ([`card_clock_held`]).
    ///
    /// Every send of lists to a queue is followed by a signal on a fence of the
    /// clock's own for that queue ([`Host::card_sent`]). A thread of the clock
    /// per queue waits for the newest signal on it and notes the moment the
    /// card reached it with nothing newer sent; the next send to that queue
    /// ends that queue's idle stretch.
    card_clock_us: [std::sync::atomic::AtomicU64; 6],
    /// Of the thread that holds the submission lock: the microseconds it has
    /// worked so far (preparing, copying back; not its waits for the card), and
    /// since when it works now ([`now_us`] plus one; 0: it does not).
    working: [std::sync::atomic::AtomicU64; 2],
    windowed: Mutex<Option<Windowed>>,
    host: OnceLock<Option<Host>>,
}

pub(crate) static RUNTIME: Runtime = Runtime {
    on_failure: OnceLock::new(),
    on_report: Mutex::new(Vec::new()),
    on_every_report: OnceLock::new(),
    on_frame_thread: OnceLock::new(),
    card_work: Mutex::new(None),
    card_passes: [const { std::sync::atomic::AtomicU64::new(0) }; 3],
    presents_ahead: Mutex::new(None),
    preparing: [
        std::sync::atomic::AtomicU64::new(0),
        std::sync::atomic::AtomicU64::new(0),
    ],
    made: [const { std::sync::atomic::AtomicU64::new(0) }; 6],
    alive: [const { std::sync::atomic::AtomicU64::new(0) }; 8],
    lists: [const { std::sync::atomic::AtomicU64::new(0) }; 4],
    retired: Mutex::new(std::collections::VecDeque::new()),
    started: std::sync::atomic::AtomicU64::new(0),
    finished: std::sync::atomic::AtomicU64::new(0),
    finished_at: std::sync::atomic::AtomicU64::new(0),
    small_lists: Mutex::new(Vec::new()),
    copy_lists: Mutex::new(Vec::new()),
    copies_unsignalled: std::sync::atomic::AtomicBool::new(false),
    copy_waits: [const { std::sync::atomic::AtomicU64::new(0) }; 2],
    copy_counts: [const { std::sync::atomic::AtomicU64::new(0) }; 2 * COPY_CLASSES + 2],
    card_order: [const { std::sync::atomic::AtomicU64::new(0) }; 10],
    recheck: [const { std::sync::atomic::AtomicU64::new(0) }; 9],
    mesh_groups: [const { std::sync::atomic::AtomicU64::new(0) }; 2],
    budget_spent: [const { std::sync::atomic::AtomicU64::new(0) }; 2],
    clamp_notes: [const { std::sync::atomic::AtomicU64::new(0) }; 2],
    shown_in: std::sync::atomic::AtomicUsize::new(0),
    arc_pairs: AtomicU64::new(0),
    arc_safe: AtomicU64::new(0),
    arc_relaxed: AtomicU64::new(0),
    times: Mutex::new(None),
    line: Mutex::new(Line {
        line: Vec::new(),
        written: Vec::new(),
        by_copy: Vec::new(),
        lists: 0,
        settling: false,
        poke: false,
        landed: Vec::new(),
        in_hand: Vec::new(),
    }),
    line_moved: std::sync::Condvar::new(),
    late_stats: [const { std::sync::atomic::AtomicU64::new(0) }; 18],
    late_waited: [const { std::sync::atomic::AtomicU64::new(0) }; 11],
    #[cfg(feature = "diagnostics")]
    read_settles: [const { std::sync::atomic::AtomicU64::new(0) }; 10],
    #[cfg(feature = "diagnostics")]
    read_first: [const { std::sync::atomic::AtomicU64::new(0) }; 8],
    #[allow(clippy::type_complexity)]
    in_air: std::sync::RwLock::new((Vec::new(), Vec::new())),
    fill_late: [const { std::sync::atomic::AtomicU64::new(0) }; 6],
    constants_in_place: std::sync::atomic::AtomicU64::new(0),
    card_constants: [const { std::sync::atomic::AtomicU64::new(0) }; 12],
    caption: Mutex::new(Caption {
        own: None,
        trial: None,
        status: None,
        meter: String::new(),
    }),
    note_books: Mutex::new(Vec::new()),
    wide_refresh: [const { std::sync::atomic::AtomicU64::new(0) }; 6],
    #[cfg(feature = "diagnostics")]
    let_go: Mutex::new(None),
    #[cfg(feature = "diagnostics")]
    let_go_n: std::sync::atomic::AtomicUsize::new(0),
    tearing: std::sync::atomic::AtomicBool::new(false),
    coarse_ms: std::sync::atomic::AtomicU64::new(0),
    scratch_on_card: [const { std::sync::atomic::AtomicU64::new(0) }; 2],
    spare: Mutex::new([Spare::new(), Spare::new(), Spare::new(), Spare::new()]),
    land_stats: [const { std::sync::atomic::AtomicU64::new(0) }; 2],
    relay_moved: std::sync::Condvar::new(),
    line_landed: std::sync::Condvar::new(),
    queue_order: Mutex::new(0),
    relay_fetch: Mutex::new(None),
    relay_stats: [const { std::sync::atomic::AtomicU64::new(0) }; 5],
    inflight_stats: [const { std::sync::atomic::AtomicU64::new(0) }; 4],
    retirements: [const { std::sync::atomic::AtomicU64::new(0) }; 2],
    trail: Mutex::new(std::collections::VecDeque::new()),
    submitting: [const { std::sync::atomic::AtomicU64::new(0) }; 3],
    submission_us: [
        std::sync::atomic::AtomicU64::new(0),
        std::sync::atomic::AtomicU64::new(0),
    ],
    copy_back: [
        std::sync::atomic::AtomicU64::new(0),
        std::sync::atomic::AtomicU64::new(0),
    ],
    card_clock_us: [const { std::sync::atomic::AtomicU64::new(0) }; 6],
    working: [const { std::sync::atomic::AtomicU64::new(0) }; 2],
    windowed: Mutex::new(None),
    host: OnceLock::new(),
};
