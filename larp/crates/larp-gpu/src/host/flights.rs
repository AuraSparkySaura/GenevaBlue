/// What [`Host::submit`] hands back for a submission it sent and did not
/// wait for.
struct Sent {
    /// Its number among the submissions started.
    number: u64,
    /// The host queue its lists went to (`crate::queues`), and the value
    /// signalled on that queue's fence behind them.
    queue: usize,
    fence: u64,
    card: Option<CardPlan>,
    back: Vec<Declared>,
    /// Ranges its card copies wrote from other copies ([`Closed`]).
    closed: Vec<Closed>,
    /// Title memory ranges written by its texture read-backs on landing.
    backs: Vec<(usize, usize)>,
    /// Its bottom-of-pipe writes: address, what, bytes, and the value of
    /// its host queue's fence signalled behind the list that holds the
    /// write (at most `fence`: a list that ends at a write a queue may wait
    /// for ends a group of the submission's lists, [`Host::submit`]).
    writes: Vec<(usize, crate::queue::Written, usize, u64)>,
    /// What its lists touch, for the other host queue's work sent while
    /// it may run.
    touch: Option<Parts>,
    /// The marks of its lists of the layer's own (`crate::cardzones`).
    layers: Vec<crate::cardzones::Layer>,
    /// How its lists were sent (`crate::cardzones::sent_at`).
    sent_at: crate::cardzones::Sending,
}

/// A submission on the card that has not been waited for ([`late`]): its
/// host lists, taken from the title's (which it may reset meanwhile), and
/// what is to be done once it has run.
struct Flight {
    number: u64,
    /// The host queue its lists run on (`crate::queues`), and the value
    /// signalled on that queue's fence behind them.
    queue: usize,
    fence: u64,
    lists: Vec<crate::list::Detached>,
    order: Vec<usize>,
    card: Option<CardPlan>,
    back: Vec<Declared>,
    closed: Vec<Closed>,
    backs: Vec<(usize, usize)>,
    /// As [`Sent`]'s.
    touch: Option<Parts>,
    /// As [`Sent`]'s, landed with its lists.
    layers: Vec<crate::cardzones::Layer>,
    /// As [`Sent`]'s.
    sent_at: crate::cardzones::Sending,
    /// geneva (2026-12-11): when the flight was put in the line, for the report of slow flights
    /// ([`slow_flights`]).
    put: std::time::Instant,
}

/// What a submission's own work beside the title's commands did, for the
/// order between the host queues: what its copies of textures and objects
/// read back (`crate::copyback::behind`) touch, behind its lists, and the
/// host copies its fills on the card read.
#[derive(Default)]
struct PreludeNotes {
    back: crate::copyback::Touched,
    read: Vec<usize>,
}

/// A texture as a submission uses it ([`Touch`]).
#[derive(Clone, Copy)]
struct TexUse {
    /// A list writes it ([`Named`]'s); else the lists only read it or
    /// state its layout.
    write: bool,
    /// The layer takes it to a copy layout and back behind the lists, for
    /// the copy of a texture read back (`crate::copyback::behind`): the
    /// one layout change that is not the title's.
    bracket: bool,
}

/// What a submission's lists and the layer's work in them touch, as far as
/// the layer tracks it: the textures they name and those the layer takes
/// to a copy layout, the ranges of host copies they bring up to date
/// and those their shaders and card copies write, what the layer's copies
/// on the card read, the copies of memory the GPU owns they name, the
/// copies their compare in the card's memory reads, the copies their fills
/// on the card read. What shaders read through views they pick from a heap
/// by a computed index is not in it.
#[derive(Default)]
struct Touch {
    textures: FastMap<usize, TexUse>,
    /// By host copy (its pointer): title address ranges, sorted and joined.
    reads: FastMap<usize, Vec<(usize, usize)>>,
    writes: FastMap<usize, Vec<(usize, usize)>>,
    /// What the layer's copies on the card read ([`HostList::card_constants`],
    /// the card copies of [`refresh_late`]).
    steps: FastMap<usize, Vec<(usize, usize)>>,
    /// Copies of memory the GPU owns and buffer objects the lists name
    /// (read or written: not told apart).
    held: FastSet<usize>,
    /// The host copies the compare in the card's memory reads.
    card: FastSet<usize>,
    card_proof: Option<Box<CardProof>>,
    /// The host copies the fills of [`fill_late`] read in the preludes.
    fills: FastSet<usize>,
    /// The value of its host queue's fence signalled last before its
    /// lists: its marks (the signals behind its groups,
    /// [`Host::send_groups`]) and its fence are above it, and no other
    /// signal of that queue lies between them ([`bracketed`]).
    from: u64,
}

/// What a submission touches by the parts its lists went to its queue in ([`Host::send_groups`]), each with the value of
/// the queue's fence signalled behind it, rising ([`Touch::parts`]): the other queue's work goes behind the last part it
/// shares something with, not behind the lists sent after that one.
type Parts = Vec<(u64, Touch)>;

/// A flight as [`across`] is given it: its parts whose signal is above `floor` (what is below the card has run, or the
/// title's order has the work behind it), or the flight as one where what it touches is not known.
fn parts_above(fence: u64, parts: Option<&[(u64, Touch)]>, floor: u64) -> Vec<(u64, Option<&Touch>)> {
    match parts {
        None => vec![(fence, None)],
        Some(parts) => parts.iter().filter(|p| p.0 > floor).map(|p| (p.0, Some(&p.1))).collect(),
    }
}

impl Touch {
    /// geneva (25 Dec 2026): the same by the parts the lists `runs` go to the queue in, for [`Parts`]: `marked` of them
    /// with a signal of their own behind them, then the rest; `groups_of` says per list which one it is in (a number
    /// from `marked` on: the last). The work of the layer's own behind the lists, the compare `card` and the copies
    /// back `noted` names (every one: what writes an object or a texture they read goes behind them), is the last part's. What the layer moves ahead of a list may run in an earlier part than the
    /// list's, never in a later one: behind the list's part is behind it too.
    ///
    /// Before, the other queue waited for the whole submission where it shared a picture with its first list: 13 ms a
    /// frame in a shootout. Test flag `touch_whole`: as before.
    fn parts(
        self,
        runs: &[&HostList],
        groups_of: &[usize],
        marked: usize,
        card: Option<&CardPlan>,
        noted: &PreludeNotes,
    ) -> Vec<Touch> {
        if marked == 0 || crate::trial::flag("touch_whole") {
            return vec![self];
        }
        // (Which list a fill on the card stands ahead of is not noted: each part has them all.)
        let fills = PreludeNotes { read: noted.read.clone(), ..Default::default() };
        (0..=marked)
            .map(|part| {
                let of: Vec<&HostList> =
                    runs.iter().zip(groups_of).filter(|(_, group)| (**group).min(marked) == part).map(|(list, _)| *list).collect();
                if part < marked {
                    return Touch::of(&of, None, &fills, self.from);
                }
                let mut last = Touch::of(&of, card, noted, self.from);
                // (A picture copied back at the end counts as written where any list of the submission wrote it.)
                for (key, usage) in last.textures.iter_mut().filter(|(_, usage)| usage.bracket) {
                    usage.write |= self.textures.get(key).is_some_and(|whole| whole.write);
                }
                last
            })
            .collect()
    }

    /// Of the lists `runs` of a submission, with its compare `card` and
    /// what its own work did, `noted`; `from`, its host queue's fence value
    /// signalled last before its lists.
    fn of(runs: &[&HostList], card: Option<&CardPlan>, noted: &PreludeNotes, from: u64) -> Touch {
        use std::sync::Arc;
        let mut t = Touch { from, ..Touch::default() };
        let add = |to: &mut FastMap<usize, Vec<(usize, usize)>>, shadow: usize, from: usize, end: usize| {
            to.entry(shadow).or_default().push((from, end));
        };
        for list in runs {
            for (&key, n) in list.named.lock().unwrap_or_else(|e| e.into_inner()).iter() {
                t.textures.entry(key).or_insert(TexUse { write: false, bracket: false }).write |= n.write;
            }
            {
                let deferred = list.deferred();
                for step in &deferred.copies {
                    match step {
                        Step::Refresh(shadow, address, len, _) | Step::Exact(shadow, address, len, _) => {
                            add(&mut t.reads, Arc::as_ptr(shadow) as usize, *address, *address + *len)
                        }
                        Step::GpuWrite(shadow, address, len) => {
                            add(&mut t.writes, Arc::as_ptr(shadow) as usize, *address, *address + *len)
                        }
                        _ => {}
                    }
                }
                for &key in deferred.copies_held.keys() {
                    t.held.insert(key);
                }
            }
            for (shadow, address, len) in list.card_declared.lock().unwrap_or_else(|e| e.into_inner()).iter() {
                add(&mut t.writes, Arc::as_ptr(shadow) as usize, *address, *address + *len);
            }
            for (shadow, address, len, from) in list.card_closed.lock().unwrap_or_else(|e| e.into_inner()).iter() {
                add(&mut t.writes, Arc::as_ptr(shadow) as usize, *address, *address + *len);
                add(&mut t.steps, Arc::as_ptr(from) as usize, *address, *address + *len);
            }
            for &(shadow, from, end) in list.card_reads.lock().unwrap_or_else(|e| e.into_inner()).iter() {
                add(&mut t.steps, shadow, from, end);
            }
        }
        // The layer's own: a texture taken to a copy layout and back, one copied as it is, an object copied out of.
        for &key in &noted.back.moved {
            t.textures.entry(key).or_insert(TexUse { write: false, bracket: false }).bracket = true;
        }
        for &key in &noted.back.read {
            t.textures.entry(key).or_insert(TexUse { write: false, bracket: false });
        }
        t.held.extend(noted.back.objects.iter().copied());
        t.fills.extend(noted.read.iter().copied());
        if let Some(plan) = card {
            t.card.extend(plan.ranges.iter().map(|r| Arc::as_ptr(&r.shadow) as usize));
            if arc_audit() || arc_disjoint() {
                t.card_proof = CardProof::of(plan).map(Box::new);
            }
        }
        for ranges in t.reads.values_mut().chain(t.writes.values_mut()).chain(t.steps.values_mut()) {
            *ranges = crate::shadow::joined(std::mem::take(ranges));
        }
        t
    }

    /// Whether the submission names host copy `shadow` at all.
    fn names(&self, shadow: usize) -> bool {
        self.held.contains(&shadow)
            || self.reads.contains_key(&shadow)
            || self.writes.contains_key(&shadow)
            || self.steps.contains_key(&shadow)
            || self.card.contains(&shadow)
            || self.fills.contains(&shadow)
    }
}

/// geneva (28 Dec 2026): what lists store into title memory and what of it they read, by the title's addresses: their
/// programs on the card, and the processor for them at their submission ([`Step`]). A [`Touch`] names a copy the card owns
/// without saying who writes it, which is enough between the title's queues (its fences order them) and not where the layer
/// changes the order inside one (`crate::turns`).
#[derive(Default)]
struct Stores {
    /// It may be anywhere. (A program that stores and picks views from the heap does not count: of the title's the two
    /// that cull meshlets are such, and all they store into stands in their tables, which are noted.)
    anywhere: bool,
    at: Vec<(usize, usize)>,
    kept: Vec<(usize, usize)>,
}

/// geneva (29 Dec 2026): what of the fed heap (`crate::heapfeed`) the commands of a list use. Nearly every list holds that heap's
/// copy, for some constants of its own, so that two lists hold it does not say that they have anything to do with each other:
/// in one long run the light under water stayed behind the wind for that alone in half of the frames, for one store
/// somewhere in the 174 MB.
#[derive(Default)]
struct FedUses {
    /// It may be any of it.
    any: std::sync::atomic::AtomicBool,
    at: Mutex<Vec<(u64, u64)>>,
}

impl FedUses {
    /// More ranges than this: any of it.
    const MOST: usize = 1 << 15;

    fn all(&self) {
        // (Asked at every draw: written once.)
        if !self.any.load(Ordering::Relaxed) {
            self.any.store(true, Ordering::Relaxed);
        }
    }

    fn note(&self, from: u64, to: u64) {
        let mut at = self.at.lock().unwrap_or_else(|e| e.into_inner());
        // (Most commands use what the few before them did.)
        if at.iter().rev().take(8).any(|r| r.0 <= from && to <= r.1) {
            return;
        }
        if at.len() < Self::MOST {
            at.push((from, to));
        } else {
            self.all();
        }
    }

    fn clear(&self) {
        self.any.store(false, Ordering::Relaxed);
        self.at.lock().unwrap_or_else(|e| e.into_inner()).reuse();
    }

    /// The ranges used of the heap `whole`; `held`: the list holds its copy (with nothing noted then, it is not known what of it).
    fn of(&self, whole: (usize, usize), held: bool) -> Vec<(usize, usize)> {
        let at = self.at.lock().unwrap_or_else(|e| e.into_inner());
        if self.any.load(Ordering::Relaxed) || held && at.is_empty() {
            return vec![whole];
        }
        at.iter().map(|&(from, to)| (from as usize, to as usize)).collect()
    }
}

#[test]
fn a_list_uses_of_the_fed_heap_what_it_asked_for_or_any_of_it() {
    let heap = (0x1000, 0x9000);
    let uses = FedUses::default();
    // Nothing noted: nothing of it, or not known what where the list holds it.
    assert!(uses.of(heap, false).is_empty());
    assert_eq!(uses.of(heap, true), [heap]);
    // What a use before covers is not kept again.
    for (from, to) in [(0x2000, 0x2100), (0x2010, 0x2020), (0x2000, 0x2200)] {
        uses.note(from, to);
    }
    assert_eq!(uses.of(heap, true), [(0x2000, 0x2100), (0x2000, 0x2200)]);
    // Any of it, whatever was noted before and is after; the next recording begins anew.
    uses.all();
    uses.note(0x3000, 0x3100);
    assert_eq!(uses.of(heap, false), [heap]);
    uses.clear();
    assert!(uses.of(heap, false).is_empty());
    uses.note(0x3000, 0x3100);
    assert_eq!(uses.of(heap, true), [(0x3000, 0x3100)]);
    // Too many to keep.
    (0..=FedUses::MOST as u64).for_each(|n| uses.note(0x10_0000 + 32 * n, 0x10_0010 + 32 * n));
    assert_eq!(uses.of(heap, true), [heap]);
}

impl Stores {
    fn of(lists: &[&HostList]) -> Stores {
        let mut s = Stores::default();
        lists.iter().for_each(|l| s.add(l));
        s.tidied()
    }

    /// The ranges in order, each once, as [`Stores::cross`] needs them.
    fn tidied(mut self) -> Stores {
        self.at = crate::shadow::joined(self.at);
        self.kept = crate::shadow::joined(self.kept);
        self
    }

    fn add(&mut self, list: &HostList) {
        self.anywhere |= !crate::indirect::ahead_on() || !matches!(list.stored.load(Ordering::Relaxed), 0 | 2);
        for at in [&list.stored_at, &list.stored_late] {
            let at = at.lock().unwrap_or_else(|e| e.into_inner());
            self.at.extend(at.iter().map(|&(from, to)| (from as usize, to as usize)));
        }
        let deferred = list.deferred();
        let mut fed = None;
        for copy in deferred.copies_held.values() {
            let (start, len) = copy.span();
            let whole = (start as usize, start.saturating_add(len) as usize);
            if copy.fed() {
                fed = Some(whole);
            } else {
                self.kept.push(whole);
            }
        }
        // (A program that picks buffers by an index may use the heap without the list holding it.)
        if let Some(whole) = fed.or_else(crate::heapfeed::span) {
            self.kept.extend(list.fed.of(whole, fed.is_some()));
        }
        deferred.copies.iter().for_each(|step| self.step(step));
    }

    /// And those of `other`; not in order yet.
    fn join(&mut self, other: Stores) {
        self.anywhere |= other.anywhere;
        self.at.extend(other.at);
        self.kept.extend(other.kept);
    }

    fn step(&mut self, step: &Step) {
        let span = |at: usize, len: usize| (at, at.saturating_add(len));
        match step {
            Step::Copy(to, from, len, _) => {
                self.at.push(span(*to, *len));
                self.kept.push(span(*from, *len));
            }
            Step::Fill(_, from, len, _)
            | Step::HostRead(from, len, _)
            | Step::Refresh(_, from, len, _)
            | Step::Exact(_, from, len, _) => self.kept.push(span(*from, *len)),
            Step::GpuWrite(_, to, len) => self.at.push(span(*to, *len)),
            Step::Run(_) => self.anywhere = true,
            Step::Host(_) => {}
        }
    }

    /// The first place one of the two stores into that the other stores into too or reads, and what the other has there; all of
    /// memory if one of them may store anywhere.
    fn cross(&self, other: &Stores) -> Option<[(usize, usize); 2]> {
        if self.anywhere || other.anywhere {
            return Some([(0, usize::MAX); 2]);
        }
        let meet = |a: &[(usize, usize)], b: &[(usize, usize)]| {
            let &(from, to) = b.iter().find(|&&(from, to)| touches(a, from, to))?;
            let &store = a.iter().find(|r| r.0 < to && from < r.1)?;
            Some([store, (from, to)])
        };
        meet(&self.at, &other.at).or_else(|| meet(&self.at, &other.kept)).or_else(|| meet(&other.at, &self.kept))
    }
}

/// geneva (28 Dec 2026): why lists of one of the title's queues keep their order ([`Host::apart`], [`Host::tied`]).
#[derive(Clone, Copy)]
enum Tie {
    /// Something of one list by itself.
    Alone(&'static str),
    /// One stores there, and the other stores or reads there ([`Stores::cross`]).
    Store([(usize, usize); 2]),
    /// Both use it and one writes it.
    Shares(What),
    /// A picture one of them takes to another layout and the other names.
    Turned(usize),
}

impl Tie {
    /// For the log; `runs`: lists of which some name the pictures.
    fn said(self, runs: &[&HostList]) -> Box<str> {
        match self {
            Tie::Alone(why) => why.into(),
            Tie::Store([_, (_, usize::MAX)]) => "a store that may be anywhere".into(),
            Tie::Store([(at, end), (from, to)]) => {
                format!("a store into {at:#x}+{}, of which the other uses {from:#x}+{}", end - at, to - from).into()
            }
            Tie::Shares(what) => what.said(runs),
            Tie::Turned(key) => format!("{}, taken to another layout", What::Picture(key, false, false).said(runs)).into(),
        }
    }
}

#[test]
fn what_one_stores_and_another_keeps_ties_them() {
    let s = |at: &[(usize, usize)], kept: &[(usize, usize)]| {
        Stores { anywhere: false, at: at.to_vec(), kept: kept.to_vec() }.tidied()
    };
    let ripples = s(&[(100, 200)], &[(500, 600), (100, 200)]);
    // Both only read the last; one ends where the other begins.
    assert!(ripples.cross(&s(&[(200, 300)], &[(500, 600)])).is_none() && ripples.cross(&s(&[], &[])).is_none());
    for tied in [s(&[(199, 300)], &[]), s(&[], &[(0, 101)]), s(&[(700, 800), (550, 560)], &[])] {
        assert!(ripples.cross(&tied).is_some() && tied.cross(&ripples).is_some());
    }
    // The store first, then what the other has there, whichever of the two it is.
    let reads = s(&[], &[(0, 101)]);
    assert_eq!((ripples.cross(&reads), reads.cross(&ripples)), (Some([(100, 200), (0, 101)]), Some([(100, 200), (0, 101)])));
    assert_eq!(ripples.cross(&Stores { anywhere: true, ..Stores::default() }), Some([(0, usize::MAX); 2]));
    assert_eq!(crate::indirect::Stored::Picked as u8, 2);
}

#[test]
fn what_the_processor_does_at_a_submission_counts_too() {
    let of = |steps: &[Step]| {
        let mut s = Stores::default();
        steps.iter().for_each(|step| s.step(step));
        s.tidied()
    };
    let from = StepFrom::CopyRegion;
    // The title copies into constants that another list reads; it reads what another copies into.
    let copies = of(&[Step::Copy(0x1000, 0x5000, 0x100, from)]);
    assert!(copies.cross(&of(&[Step::HostRead(0x10f0, 0x20, Box::new(|| ()))])).is_some());
    assert!(copies.cross(&of(&[Step::Copy(0x5080, 0x9000, 4, from)])).is_some());
    assert!(copies.cross(&of(&[Step::HostRead(0x5000, 0x100, Box::new(|| ())), Step::Host(Box::new(|| ()))])).is_none());
    assert!(copies.cross(&of(&[Step::Run(Box::new(|| ()))])).is_some());
}

/// geneva (28 Dec 2026): what lists use, as far as the layer can tell, to know whether others may change places with them
/// (`crate::turns`).
#[derive(Default)]
struct Uses {
    touch: Touch,
    /// The pictures their barriers take to a layout.
    turned: Vec<usize>,
    stores: Stores,
}

impl Uses {
    fn of(runs: &[&HostList]) -> Uses {
        Uses {
            touch: Touch::of(runs, None, &PreludeNotes::default(), 0),
            turned: runs.iter().flat_map(|l| l.turned()).collect(),
            stores: Stores::of(runs),
        }
    }

    /// Why these and `other` have to keep their order: they use something in common that one of them writes ([`Stores`],
    /// [`Touch`]), or one takes a picture to another layout that the other names. None: they need not.
    fn tie(&self, other: &Uses) -> Option<Tie> {
        if let Some(at) = self.stores.cross(&other.stores) {
            return Some(Tie::Store(at));
        }
        let shares = meet_options(&self.touch, &other.touch, false, false);
        if shares.order {
            return Some(Tie::Shares(shares.what.unwrap_or(What::Compares)));
        }
        let turned = |a: &Uses, b: &Uses| {
            a.turned.iter().copied().find(|key| b.touch.textures.contains_key(key) || b.turned.contains(key))
        };
        turned(self, other).or_else(|| turned(other, self)).map(Tie::Turned)
    }
}

#[test]
fn a_picture_one_turns_ties_those_that_name_it() {
    let uses = |names: &[(usize, bool)], turned: &[usize]| {
        let mut u = Uses { turned: turned.to_vec(), ..Uses::default() };
        u.touch.textures.extend(names.iter().map(|&(key, write)| (key, TexUse { write, bracket: false })));
        u
    };
    let water = uses(&[(1, true), (2, false), (3, false)], &[1, 2]);
    // Both read the third, which nobody turns.
    assert!(water.tie(&uses(&[(3, false), (4, true)], &[4])).is_none());
    // One the water writes; one it only takes to another layout; one it reads and the other turns, or writes.
    for street in [uses(&[(1, false)], &[]), uses(&[(2, false)], &[]), uses(&[(3, false)], &[3]), uses(&[(3, true)], &[])] {
        assert!(water.tie(&street).is_some() && street.tie(&water).is_some());
    }
}

/// What the light under water went past last ([`Host::goes_past`]).
static PASSED: Mutex<Option<Uses>> = Mutex::new(None);

/// geneva (30 Dec 2026): the wind the compute queue was given last by itself ([`Host::wind_goes`]): the values of that queue's
/// fence before it and behind it (0: it is being sent), what it uses, and where it stores a value behind its work. `number`: of
/// two sent at one moment each says of itself alone that it went.
struct WindWent {
    number: u64,
    from: u64,
    to: u64,
    uses: Uses,
    values: Vec<(usize, usize)>,
}

static WIND_WENT: Mutex<Option<WindWent>> = Mutex::new(None);

impl WindWent {
    /// Whether the light, which uses `light` and stores values into `values`, need not wait for it where `sent` is the value
    /// signalled last on its queue: the values before and behind it, or why it does.
    fn passed_by(&self, light: &Uses, values: &[(usize, usize)], sent: u64) -> Result<(u64, u64), crate::turns::Waits> {
        if self.to != sent || self.from >= self.to {
            return Err(crate::turns::Waits::Others);
        }
        let one = self.values.iter().any(|&(a, b)| values.iter().any(|&(c, d)| a < d && c < b));
        if one || self.uses.tie(light).is_some() { Err(crate::turns::Waits::Tied) } else { Ok((self.from, self.to)) }
    }
}

#[test]
fn the_light_goes_past_a_wind_that_is_the_last_and_shares_nothing() {
    use crate::turns::Waits;
    let uses = |names: &[(usize, bool)]| {
        let mut u = Uses::default();
        u.touch.textures.extend(names.iter().map(|&(key, write)| (key, TexUse { write, bracket: false })));
        u
    };
    let wind = |from, to| WindWent { number: 0, from, to, uses: uses(&[(1, true), (2, false)]), values: vec![(0x100, 0x108)] };
    let light = uses(&[(2, false), (3, true)]);
    assert!(matches!(wind(4, 6).passed_by(&light, &[(0x108, 0x110)], 6), Ok((4, 6))));
    // The queue was given more behind it; it is being sent still, or nothing was.
    for (from, to, sent) in [(4, 6, 7), (4, 0, 6), (6, 6, 6)] {
        assert!(matches!(wind(from, to).passed_by(&light, &[], sent), Err(Waits::Others)));
    }
    // One writes what the other reads; both store a value into one place.
    assert!(matches!(wind(4, 6).passed_by(&uses(&[(1, false)]), &[], 6), Err(Waits::Tied)));
    assert!(matches!(wind(4, 6).passed_by(&light, &[(0x104, 0x10c)], 6), Err(Waits::Tied)));
}

/// The places `runs` store a value into behind their work ([`HostList::writes_with`]).
fn value_places(runs: &[&HostList]) -> Vec<(usize, usize)> {
    runs.iter().flat_map(|l| l.deferred().writes.iter().map(|&(at, _, n)| (at, at + n)).collect::<Vec<_>>()).collect()
}

pub(crate) fn arc_d3d_audit() -> bool {
    larp_core::config::active().arc_d3d_audit.unwrap_or(false)
}

// Local extension of the LarpCity queue tracker. Auditing never selects a new fence.
fn arc_audit() -> bool {
    larp_core::config::active().arc_queue_audit.unwrap_or(false)
}
fn arc_disjoint() -> bool {
    larp_core::config::active().arc_queue_disjoint.unwrap_or(false)
}

struct CardFootprint {
    shadow: usize,
    resource: usize,
    title: (u64, u64),
    gpu: (u64, u64),
}
struct CardProof {
    comparison: bool,
    buffers: Vec<CardFootprint>,
}

impl CardProof {
    fn of(plan: &CardPlan) -> Option<Self> {
        // Whole buffers also cover hashing at partial piece boundaries.
        let mut buffers = Vec::<CardFootprint>::new();
        for range in &plan.ranges {
            let s = &range.shadow;
            let shadow = std::sync::Arc::as_ptr(s) as usize;
            let (base, size) = s.span();
            let end = base.checked_add(size)?;
            let gpu = s.gpu(base);
            let (lo, hi) = range.declared;
            if lo >= hi || (lo as u64) < base || (hi as u64) > end || base == 0 || gpu == 0 {
                return None;
            }
            if !buffers.iter().any(|b| b.shadow == shadow) {
                buffers.push(CardFootprint { shadow, resource: s.buffer.as_raw() as usize,
                    title: (base, end), gpu: (gpu, gpu.checked_add(size)?) });
            }
        }
        Some(Self { comparison: plan.inflight || plan.check.is_some() || plan.ranges.iter().any(|r| r.compared), buffers })
    }

    fn disjoint(a: &Touch, b: &Touch) -> bool {
        let (Some(x), Some(y)) = (&a.card_proof, &b.card_proof) else { return false };
        // Both compares can write CardWork::differs and take ordered tickets.
        if (x.comparison && y.comparison) || x.buffers.is_empty() || y.buffers.is_empty() {
            return false;
        }
        for (t, proof) in [(a, x), (b, y)] {
            if !t.fills.is_empty() || !t.held.is_empty() || proof.buffers.len() != t.card.len() {
                return false;
            }
            for (key, spans) in t.reads.iter().chain(&t.writes).chain(&t.steps) {
                let Some(buf) = proof.buffers.iter().find(|buf| buf.shadow == *key) else { return false };
                if spans.is_empty() || spans.iter().any(|&(l, h)|
                    l >= h || (l as u64) < buf.title.0 || (h as u64) > buf.title.1) {
                    return false;
                }
            }
        }
        let separate = |(lo, hi): (u64, u64), (l, h): (u64, u64)| lo < hi && l < h && (hi <= l || h <= lo);
        x.buffers.iter().all(|u| !b.names(u.shadow) && y.buffers.iter().all(|v|
            !a.names(v.shadow) && u.resource != v.resource &&
            separate(u.title, v.title) && separate(u.gpu, v.gpu)))
    }
}

use std::sync::atomic::AtomicU64;

fn arc_wait(queue: usize, value: u64, why: usize) {
    if arc_audit() {
        let reason = match why {
            crate::queues::WHY_TITLE => "title-fence",
            crate::queues::WHY_SHARED => "shared",
            crate::queues::WHY_SEND => "upload",
            crate::queues::WHY_UNTOLD => "untracked",
            crate::queues::WHY_SETUP => "setup",
            crate::queues::WHY_FETCH => "relay-fetch",
            _ => "other",
        };
        tracing::info!(queue, value, reason, "arc.wait");
    }
}

#[test]
fn arc_queue_proof() {
    fn flight(k: usize, base: u64, gpu: u64, comparison: bool) -> Touch {
        let mut t = Touch::default();
        t.card.insert(k);
        t.card_proof = Some(Box::new(CardProof { comparison, buffers: vec![CardFootprint {
            shadow: k, resource: k, title: (base, base + 10), gpu: (gpu, gpu + 10)
        }] }));
        t
    }
    let a = flight(1, 100, 1000, true);
    let mut b = flight(2, 110, 1010, false);
    assert!(meet_options(&a, &b, false, false).order);
    assert!(meet_options(&a, &b, true, false).order);
    assert!(!meet_options(&a, &b, false, true).order);
    assert!(!meet_options(&b, &a, true, true).order);
    for c in [flight(2, 109, 1010, false), flight(2, 110, 1009, false),
              flight(1, 110, 1010, false), flight(2, 110, 1010, true)] {
        assert!(meet_options(&a, &c, true, true).order);
    }
    b.held.insert(3);
    assert!(meet_options(&a, &b, false, true).order);
    b.held.clear();
    b.steps.insert(2, vec![(110, 121)]);
    assert!(meet_options(&a, &b, false, true).order);
    b.steps.insert(2, vec![(110, 120)]);
    assert!(!meet_options(&a, &b, false, true).order);
    b.card_proof = None;
    assert!(meet_options(&a, &b, false, true).order);
    let mut a = Touch::default();
    let mut b = Touch::default();
    a.writes.insert(1, vec![(1, 5)]);
    b.reads.insert(1, vec![(4, 8)]);
    assert!(meet_options(&a, &b, false, true).ranges);
    b.reads.clear();
    b.steps.insert(1, vec![(3, 8)]);
    assert!(meet_options(&b, &a, true, true).order);
    b.steps.clear();
    a.textures.insert(1, TexUse { write: true, bracket: false });
    b.textures.insert(1, TexUse { write: false, bracket: false });
    assert!(meet_options(&a, &b, false, true).order);
}

/// What a submission and a flight of the other host queue the card may
/// still run share ([`meet`]).
#[derive(Default)]
struct Shared {
    /// The submission's work goes behind the flight.
    order: bool,
    /// Of that, a texture one of the two writes by a title command, and a
    /// range of a host copy one writes and the other touches: the pairs the
    /// title's own fences are to order between its queues.
    textures: bool,
    ranges: bool,
    /// Both name a copy of memory the GPU owns or a buffer object (reads
    /// and writes not told apart).
    held: bool,
    bracket: bool,
    steps: bool,
    compare_or_fill: bool,
    card_pair: bool,
    eligible: bool,
    /// The first of what orders them, for the log.
    what: Option<What>,
}

/// What two submissions share ([`Shared::what`]), by its key in [`Touch`].
#[derive(Clone, Copy, Debug, PartialEq)]
enum What {
    /// A picture, and whether the one that waits and the one it waits for write it.
    Picture(usize, bool, bool),
    /// A picture the layer takes to a copy layout and back.
    Bracket(usize),
    /// A range of a host copy.
    Range(usize),
    /// What a copy of the layer's on the card reads.
    Step(usize),
    /// What a compare or a fill on the card reads.
    CompareOrFill(usize),
    /// Both have a compare in the card's memory.
    Compares,
}

impl What {
    /// For the log; `runs`: the lists of the submission that waits.
    fn said(self, runs: &[&HostList]) -> Box<str> {
        let picture = |key: usize| {
            let known = runs.iter().find_map(|list| {
                let named = list.named.lock().unwrap_or_else(|e| e.into_inner());
                // SAFETY: a plain query of a live texture.
                Some(unsafe { named.get(&key)?._copy.texture.GetDesc() })
            });
            known.map_or_else(
                || "picture".to_owned(),
                |d| format!("picture {}x{}x{} of format {} with {} mips", d.Width, d.Height, d.DepthOrArraySize, d.Format.0, d.MipLevels),
            )
        };
        let who = |on: bool, what: &str| if on { format!(", written by {what}") } else { String::new() };
        match self {
            What::Picture(key, here, there) => {
                format!("{}{}{}", picture(key), who(here, "what waits"), who(there, "what is waited for"))
            }
            What::Bracket(key) => format!("{}, copied back by the layer", picture(key)),
            What::Range(key) => format!("memory of copy {key:#x}"),
            What::Step(key) => format!("memory of copy {key:#x} a copy of ours reads"),
            What::CompareOrFill(key) => format!("memory of copy {key:#x} a compare or fill of ours reads"),
            What::Compares => "a compare of ours in each".to_owned(),
        }
        .into()
    }
}

/// Whether submission `a` must go behind flight `b` of the other host
/// queue, by what both touch as the layer tracks it (the rule is the same
/// either way round):
/// - a texture both name, one of the two writing it, or taking it to a
///   copy layout and back for a copy back (a layout change of the layer's
///   own on one queue may not meet a use on the other). A layout change a
///   barrier of the title's states is no reason: it stands on the host
///   where it stands on the console, and the title orders it against its
///   other queue's uses by its fences as it does there;
/// - a range of a host copy one writes and the other reads or writes;
/// - a host copy one writes that the other's layer copies on the card,
///   compare in the card's memory or fills on the card read;
/// - a fill of one over a copy the other's compare reads;
/// - two compares in the card's memory, whatever copies they read: the
///   fetch behind a compare takes its tickets on the card in the order the
///   lists run, and the landings count on that being the line's order
///   ([`inflight_tickets_landed`]).
///
/// Copies of memory the GPU owns and buffer objects both name are not a
/// reason: in a list the layer neither copies into them nor moves them
/// (its sends to them go ahead of a submission's lists, ordered by
/// [`Host::graphics_send`] and the compute queue's wait for the sends), so
/// what both do there is the title's commands, ordered by its fences as on
/// the console. They are counted.
fn meet(a: &Touch, b: &Touch) -> Shared {
    let audit = arc_audit();
    let relax = arc_disjoint();
    let s = meet_options(a, b, audit, relax);
    if (audit || relax) && s.card_pair {
        RUNTIME.arc_pairs.fetch_add(1, Ordering::Relaxed);
        if s.eligible {
            RUNTIME.arc_safe.fetch_add(1, Ordering::Relaxed);
            if relax {
                RUNTIME.arc_relaxed.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
    s
}

fn meet_options(a: &Touch, b: &Touch, audit: bool, relax: bool) -> Shared {
    let mut s = Shared::default();
    for (k, u) in &a.textures {
        let Some(v) = b.textures.get(k) else { continue };
        if u.write || v.write {
            s.order = true;
            s.textures = true;
            s.what.get_or_insert(What::Picture(*k, u.write, v.write));
        } else if u.bracket || v.bracket {
            s.bracket = true;
            s.order = true;
            s.what.get_or_insert(What::Bracket(*k));
        }
    }
    for (x, y) in [(a, b), (b, a)] {
        for (k, w) in &x.writes {
            if y.reads.get(k).is_some_and(|r| ranges_meet(r, w)) || y.writes.get(k).is_some_and(|r| ranges_meet(r, w)) {
                s.order = true;
                s.ranges = true;
                s.what.get_or_insert(What::Range(*k));
            }
            if y.steps.get(k).is_some_and(|r| ranges_meet(r, w)) {
                s.steps = true;
                s.order = true;
                s.what.get_or_insert(What::Step(*k));
            }
            if y.card.contains(k) || y.fills.contains(k) {
                s.compare_or_fill = true;
                s.order = true;
                s.what.get_or_insert(What::CompareOrFill(*k));
            }
        }
        if let Some(k) = x.fills.iter().find(|k| y.card.contains(*k)) {
            s.compare_or_fill = true;
            s.order = true;
            s.what.get_or_insert(What::CompareOrFill(*k));
        }
    }
    s.held = a.held.iter().any(|k| b.names(*k)) || b.held.iter().any(|k| a.names(*k));
    if !a.card.is_empty() && !b.card.is_empty() {
        s.card_pair = true;
        s.eligible = (audit || relax) && !s.order && !s.held && CardProof::disjoint(a, b);
        s.order = !(relax && s.eligible);
        if s.order {
            s.what.get_or_insert(What::Compares);
        }
    }
    s
}

/// The textures of submission `t` that the layer takes to a copy layout
/// and back for a copy back and that its lists do not write, which a
/// flight of the other host queue may read through a view picked from a
/// heap (which no [`Touch`] holds): each asks the wait for every flight of
/// the other queue. A texture the submission writes by the title's
/// commands is not asked about: the title orders its writes against every
/// read on its other queues by its fences. Nor is a layout change a
/// barrier of the title's states ([`meet`]). `newest` is the newest flight
/// of the other queue the submission is not behind yet: one that names the
/// texture is behind every flight before it on its queue, and [`meet`]
/// puts the submission behind it.
fn untold(t: &Touch, newest: &Touch) -> u32 {
    t.textures.iter().filter(|(k, u)| u.bracket && !u.write && !newest.textures.contains_key(*k)).count() as u32
}

/// The other way round from [`untold`]: the textures flight `f` of the
/// other host queue takes to a copy layout and back for a copy back that
/// submission `t`, sent after it, does not name, which `t`'s lists may
/// reach through a view picked from a heap: each asks the wait for all of
/// `f`. The copy back follows `f`'s last list, behind every mark of `f`'s
/// (the signals behind its groups, [`Host::send_groups`]), so a value wait
/// of the title's met at a mark of `f`'s puts `t` behind `f`'s lists up to
/// it and not behind the copy back. A texture `f` writes by the title's
/// commands is asked about only where the title's waits put `t` behind a
/// mark of `f`'s (`floor`, the fence value of `f`'s queue they put it
/// behind, [`Host::title_ordered`], above `f`'s `from`): the title orders a
/// use of it on its other queues behind the write by its fences, and a use
/// behind none of `f` would meet the write on the console. One `f` does
/// not write (a first copy into a buffer just asked for) is asked about
/// whatever the title's waits. A texture `t` names is [`meet`]'s.
fn bracketed(t: &Touch, f: &Touch, floor: u64) -> u32 {
    let into = floor > f.from;
    f.textures.iter().filter(|(k, u)| u.bracket && (into || !u.write) && !t.textures.contains_key(*k)).count() as u32
}

/// [`Host::graphics_lists`] and [`Host::compute_lists`]: submission `t` to
/// host queue `queue` against `flights` of the other queue, by their parts ([`parts_above`]), those above
/// the title's order (oldest first; `waited`: the other queue's fence value
/// `queue` was told to wait for so far; `floor`: the one the title's waits
/// put `t` behind, [`Host::title_ordered`]). The newest flight it shares
/// something with ([`meet`]; 0: none), and where [`untold`] found textures
/// the newest flight does not name or [`bracketed`] textures of a flight
/// `queue` is not behind yet, the newest such flight with what each found; last, for the log, what it shares with the
/// first of those.
/// The pairs the title's waits leave unordered are counted.
fn across(
    queue: usize,
    t: &Touch,
    flights: &[(u64, Option<&Touch>)],
    waited: u64,
    floor: u64,
) -> (u64, Option<(u64, [u32; 2])>, Option<What>) {
    let mut shared = 0;
    let mut what = None;
    let mut pairs = [0u64; 3];
    let (mut latest, mut found) = (0, [0u32; 2]);
    for &(fence, other) in flights {
        let Some(other) = other else {
            if arc_audit() { tracing::info!(queue, fence, "arc.pair unknown-flight"); }
            (shared, what) = (fence, None);
            continue;
        };
        let s = meet(t, other);
        if arc_audit() && (s.order || s.eligible) && fence > waited {
            tracing::info!(queue, fence, floor, texture=s.textures, bracket=s.bracket, range=s.ranges,
                step=s.steps, compare_fill=s.compare_or_fill, both_card=s.card_pair, held=s.held,
                eligible=s.eligible, ordered=s.order, "arc.pair");
        }
        if s.order {
            (shared, what) = (fence, s.what);
        }
        for (n, on) in pairs.iter_mut().zip([s.textures, s.ranges, s.held]) {
            *n += u64::from(on);
        }
        if fence > waited {
            let n = bracketed(t, other, floor);
            if n > 0 {
                latest = fence;
                found[1] += n;
            }
        }
    }
    crate::queues::unordered(queue, pairs);
    if let Some(&(fence, Some(newest))) = flights.last()
        && fence > waited
    {
        let n = untold(t, newest);
        if n > 0 {
            latest = fence;
            found[0] = n;
        }
    }
    let shared = planner::foreign(queue, t, flights, shared);
    (shared, (latest > 0).then_some((latest, found)), what)
}

#[test]
fn the_part_that_shares_is_waited_for() {
    let using = |k: usize, write: bool| {
        let mut t = Touch::default();
        t.textures.insert(k, TexUse { write, bracket: false });
        t
    };
    let parts = [(5, using(1, true)), (6, using(2, true)), (7, using(3, true))];
    let behind = |k: usize, floor: u64| across(crate::queues::GRAPHICS, &using(k, false), &parts_above(7, Some(&parts), floor), 0, floor);
    assert_eq!(behind(1, 4).0, 5);
    assert_eq!(behind(2, 4).0, 6);
    assert_eq!(behind(2, 4).2, Some(What::Picture(2, false, true)));
    assert_eq!(behind(3, 4).0, 7);
    // the title's order has it behind the part that shares
    assert_eq!(behind(1, 5).0, 0);
    // nothing shared, and what is not known
    assert_eq!(behind(4, 4).0, 0);
    assert_eq!(across(crate::queues::GRAPHICS, &using(4, false), &parts_above(7, None, 4), 0, 4).0, 7);
    // a picture the last part copies back, which a first part wrote: behind the last
    let mut last = using(1, true);
    last.textures.insert(1, TexUse { write: true, bracket: true });
    let parts = [(5, using(1, true)), (7, last)];
    assert_eq!(across(crate::queues::GRAPHICS, &using(1, false), &parts_above(7, Some(&parts), 4), 0, 4).0, 7);
    // one it copies back as it is: what writes it goes behind the copy, what reads it behind the write
    let noted = PreludeNotes {
        back: crate::copyback::Touched { moved: vec![], read: vec![1], objects: vec![9] },
        read: vec![],
    };
    let copied = Touch::of(&[], None, &noted, 0);
    assert!(copied.names(9) && !copied.names(1) && !copied.textures[&1].write && !copied.textures[&1].bracket);
    let parts = [(5, using(1, true)), (7, copied)];
    let behind = |write: bool| across(crate::queues::GRAPHICS, &using(1, write), &parts_above(7, Some(&parts), 4), 0, 4).0;
    assert_eq!((behind(true), behind(false)), (7, 5));
}

/// Whether `ranges` (sorted and joined, of one host copy) meet any of
/// `other`'s.
fn ranges_meet(ranges: &[(usize, usize)], other: &[(usize, usize)]) -> bool {
    other.iter().any(|&(from, to)| touches(ranges, from, to))
}

