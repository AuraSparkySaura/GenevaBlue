/// Whether host lists and their command memory are never released (`command_memory=keep`;
/// released past [`IDLE_MOST`] when not set).
///
/// Adapted from MaxiMaster3557 (`ed0a635e`), through LarpCity's `04296055bf`: on an Arc B580
/// releasing lists or allocators that draws had been recorded into lost the card while other
/// lists ran. Local: a list's parts that were never submitted are used again too ([`reset`]).
fn keep_command_memory() -> bool {
    static KEEP: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *KEEP.get_or_init(|| {
        let keep = matches!(larp_core::config::active().command_memory.as_deref().map(str::trim), Some("keep" | "1" | "on"));
        if keep {
            tracing::info!("host lists and their command allocators are never released (command_memory=keep)");
        }
        keep
    })
}

/// What a command counts for towards the end of its host list ([`maybe_cut`]).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Weight {
    /// A barrier or a query's begin.
    Small,
    /// A copy, a clear or a resolve.
    Copy,
    /// A draw or a dispatch, direct or indirect.
    Draw,
    /// A mesh dispatch, direct or indirect.
    Mesh,
}

/// Lists ended later than `list_cut` says, to be timed: each ends the draws before it, empties the card's
/// caches and has them filled again, 30 to 90 us in the steps of the shadows, whose lists of 32 mesh dispatches
/// took 50 to 130 us themselves (23 Dec 2026).
static LONG: crate::trial::Quick = crate::trial::Quick::new("long_lists");
static LONGER: crate::trial::Quick = crate::trial::Quick::new("longer_lists");
static WHOLE: crate::trial::Quick = crate::trial::Quick::new("whole_lists");

/// How a list is ended: as the switches say, or by the size its commands were measured at.
///
/// Measured on an Arc 140T with driver 32.0.101.9261 (lists of 60 to 300 of each command): the driver writes a list's
/// commands into the upper half of a 64 KiB block of its command memory and goes on in a block of their own after
/// it. A mesh dispatch takes 425 bytes there (indirect 431), a draw or a dispatch 110 to 280, a copy or a clear 760,
/// a barrier about 100: in units of 128 bytes, 256 of them stay in the first block.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Length {
    Asked,
    Long,
    Longer,
    Whole,
}

fn length() -> Length {
    if WHOLE.on() {
        Length::Whole
    } else if LONGER.on() {
        Length::Longer
    } else if LONG.on() {
        Length::Long
    } else {
        Length::Asked
    }
}

impl Length {
    /// The most units of a list, and those of a command of `weight`; `asked`: [`list_cut`] and [`list_cut_mesh`].
    fn of(self, weight: Weight, asked: (u32, u32)) -> (u32, u32) {
        let limit = match self {
            Length::Asked => asked.0,
            Length::Long => 256,
            Length::Longer => 768,
            Length::Whole => u32::MAX,
        };
        let units = match (self, weight) {
            (_, Weight::Small) => 1,
            (Length::Asked, Weight::Copy) => 1,
            (Length::Asked, Weight::Draw) => 4,
            (Length::Asked, Weight::Mesh) => asked.1,
            (_, Weight::Copy) => 6,
            (_, Weight::Draw) => 3,
            (_, Weight::Mesh) => 4,
        };
        (limit, units)
    }
}

#[cfg(test)]
#[test]
fn a_list_ends_by_the_size_of_its_commands() {
    let asked = (256, 8);
    let most = |length: Length, weight| {
        let (limit, units) = length.of(weight, asked);
        limit / units
    };
    assert_eq!([Weight::Mesh, Weight::Draw, Weight::Copy, Weight::Small].map(|w| most(Length::Asked, w)), [32, 64, 256, 256]);
    // (In the first block: 32 KiB of 425, 280, 760 and 100 bytes.)
    assert_eq!([Weight::Mesh, Weight::Draw, Weight::Copy, Weight::Small].map(|w| most(Length::Long, w)), [64, 85, 42, 256]);
    // (Three quarters of what an allocator is grown for: `allocators::ahead`.)
    assert_eq!([Weight::Mesh, Weight::Draw, Weight::Copy, Weight::Small].map(|w| most(Length::Longer, w)), [192, 256, 128, 768]);
    assert_eq!(Length::Whole.of(Weight::Mesh, asked).0, u32::MAX);
}

/// The most units of work a host list takes before the title's list goes on in another
/// (`list_cut`; 0, no cut, when not set): 4 a draw or dispatch, [`list_cut_mesh`] a mesh
/// dispatch, 1 a barrier, copy, clear, resolve or query begin. Adapted from the same commit,
/// which takes 256, so that a list stays in the first 64 KiB of its command memory.
fn list_cut() -> u32 {
    static UNITS: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *UNITS.get_or_init(|| {
        let units = larp_core::config::active().list_cut.unwrap_or(0);
        if units > 0 {
            tracing::info!(units, mesh = list_cut_mesh(), "title lists are cut into host lists of this many units (list_cut, list_cut_mesh)");
        }
        units
    })
}

/// The units of a mesh dispatch, direct or indirect (`list_cut_mesh`, 8 when not set).
fn list_cut_mesh() -> u32 {
    static UNITS: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *UNITS.get_or_init(|| {
        let asked = larp_core::config::active().list_cut_mesh;
        asked.filter(|&n| n > 0).unwrap_or(8)
    })
}

/// Lists cut for their length; and, with `command_memory=keep`, host lists kept that would
/// have been released: past the idle pool's room, not run, and with a title list let go.
static LONG_CUTS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static KEPT: [std::sync::atomic::AtomicU64; 3] = [const { std::sync::atomic::AtomicU64::new(0) }; 3];

/// For the report of the command allocators: lists cut for their length since the start, host
/// lists idle, and those kept ([`KEPT`]).
pub(crate) fn cut_counts() -> (u64, usize, [u64; 3]) {
    use std::sync::atomic::Ordering::Relaxed;
    let idle = IDLE.lock().unwrap_or_else(|e| e.into_inner()).0.len();
    (LONG_CUTS.load(Relaxed), idle, [0, 1, 2].map(|i| KEPT[i].load(Relaxed)))
}

/// A command of `weight` ([`Length::of`]) is about to be recorded into title list `this`: if its
/// host list would reach the limit with it, the list goes on in a new one, as at a wait
/// ([`cut`]) but with no wait between: the parts run one after another in the same submission.
/// The title's state is set again there ([`crate::draw::State::replay`]), on a list of the same
/// kind.
fn maybe_cut(this: This, weight: Weight) {
    if list_cut() == 0 || this.is_null() {
        return;
    }
    let (limit, units) = length().of(weight, (list_cut(), list_cut_mesh()));
    // SAFETY: the title passes one of our lists; a list is recorded by one
    // thread at a time and is not submitted while it records.
    let list = unsafe { &mut *this.cast_mut().cast::<List>() };
    let next = list.cut_units.saturating_add(units);
    if next < limit {
        list.cut_units = next;
        return;
    }
    goes_on(list, units);
}

/// geneva: a barrier call of the title's was just counted ([`maybe_cut`]) into title list `this`: whether its host list
/// took nothing else since the call before, or since it was opened. For a count alone.
fn idle_since_wait(this: This) -> bool {
    use windows::core::Interface;
    if this.is_null() {
        return false;
    }
    // SAFETY: as [`maybe_cut`].
    let list = unsafe { &mut *this.cast_mut().cast::<List>() };
    let host = list.host.as_ref().map_or(0, |h| h.raw().as_raw() as usize);
    let before = if list.waited.0 == host { list.waited.1 } else { 0 };
    list.waited = (host, list.cut_units);
    list.cut_units == before + 1
}

/// geneva (24 Dec 2026): a mesh draw is about to be recorded into title list `this`. One behind a wait for what
/// its own list stored cannot have its triangles made ahead of the list (`crate::plain`): once so many of a part
/// were left to the mesh stage for that, the list goes on in a new part, which has stored nothing yet and whose
/// triangles are made behind this one.
fn cut_for_triangles(this: This) {
    const LEFT_MOST: u32 = 6;
    if list_cut() == 0 || this.is_null() || !crate::plain::on() {
        return;
    }
    // SAFETY: as [`maybe_cut`].
    let list = unsafe { &mut *this.cast_mut().cast::<List>() };
    if list.host.as_ref().is_some_and(|h| h.left_behind.load(std::sync::atomic::Ordering::Relaxed) >= LEFT_MOST) {
        crate::plain::cut();
        // (The draw itself is counted right behind this, by [`maybe_cut`].)
        goes_on(list, 0);
    }
}

/// Title list `list` goes on in a new host list, with a command of `units` as its first ([`maybe_cut`]).
fn goes_on(list: &mut List, units: u32) {
    let Some(current) = list.host.as_ref() else {
        return;
    };
    if current.untouched() {
        list.cut_units = units;
        return;
    }
    let Some(fresh) = fresh_list(list.kind) else {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| tracing::warn!("command lists: no host list to cut a long list into; it goes on (said once)"));
        return;
    };
    let open = crate::query::hand_over(current);
    current.close();
    let total = LONG_CUTS.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
    if total <= 4 {
        tracing::debug!(parts = list.earlier.len() + 2, "command lists: a long list is cut (list_cut)");
    }
    if let Some(done) = list.host.replace(fresh) {
        let waits = std::mem::take(&mut list.gate);
        list.earlier.push(Part { waits, host: done });
    }
    list.cut_units = units;
    if let Some(host) = list.host.as_ref() {
        // (The part before may have written anything, and no wait of the title's lies between. What
        // is clamped ahead of this part begins with a full wait of its own, behind the part before,
        // `crate::indirect::record_ahead`: its records are read as that part left them.)
        if crate::host::arc_d3d_audit() {
            use windows::core::Interface;
            tracing::info!(cmd=?host.raw().as_raw(), parts=list.earlier.len()+1, "arc.cut weight replay");
        }
        list.state.lock().unwrap_or_else(|e| e.into_inner()).replay(host);
        crate::query::take_over(host, open);
    }
}

/// Puts host lists nothing runs any more with the idle ones, past the pool's room
/// (`command_memory=keep`): closed lists, given back here.
fn keep_idle(hosts: impl Iterator<Item = crate::host::HostList>, why: usize) {
    for host in hosts {
        host.release();
        let bytes = host.scratch_kept();
        KEPT[why].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let mut idle = IDLE.lock().unwrap_or_else(|e| e.into_inner());
        idle.0.push(Idle(host, bytes));
        idle.1 += bytes;
    }
}

/// Draw states of lists that have run, cleared (`State::clear`), for the
/// title's lists whose state goes with their submission ([`detach`]): a
/// state taken new there grew its vectors and maps again in every
/// recording. At most [`IDLE_MOST`]'s count of them.
static SPARE_STATES: std::sync::Mutex<Vec<crate::draw::State>> = std::sync::Mutex::new(Vec::new());

/// A cleared draw state ([`SPARE_STATES`]), or a new one.
fn spare_state() -> crate::draw::State {
    SPARE_STATES.lock().unwrap_or_else(|e| e.into_inner()).pop().unwrap_or_default()
}

/// A host list of `kind` (`crate::allocators`) that has run and was given back ([`IDLE`]), if one
/// is kept.
fn idle_list(kind: usize) -> Option<crate::host::HostList> {
    let mut idle = IDLE.lock().unwrap_or_else(|e| e.into_inner());
    // (The last one given back; of the two kinds there are with `compute_queue`, the last of it.)
    let at = idle.0.iter().rposition(|i| i.0.kind() == kind)?;
    let Idle(list, bytes) = idle.0.remove(at);
    idle.1 -= bytes;
    Some(list)
}

/// A host list open for recording on one of this thread's allocators (for
/// the part after a cut): one that has run, or a new one.
fn fresh_list(kind: u32) -> Option<crate::host::HostList> {
    let kind = crate::queues::list_kind(kind);
    match idle_list(kind) {
        Some(list) => {
            list.open();
            Some(list)
        }
        None => crate::host::host().and_then(|h| h.new_list_of(kind).ok()),
    }
}

/// A closed host list on no allocator, for a title list whose host side a
/// submission takes: the title's next call on its list is a reset, which
/// opens it on the thread that records ([`reset`]). One that has run, or a
/// new one.
fn spare_list(kind: u32) -> Option<crate::host::HostList> {
    let kind = crate::queues::list_kind(kind);
    idle_list(kind).or_else(|| crate::host::host().and_then(|h| h.new_closed_list(kind).ok()))
}

/// The host sides of lists whose submission has run (submissions are
/// waited for; `ran` names the ones it ran, by their place in `lists`):
/// what they held is let go, as before, and the host lists are given back
/// (their allocators with them) and kept for [`fresh_list`] and
/// [`spare_list`].
pub(crate) fn recycle(lists: Vec<Detached>, ran: &[usize]) {
    let keep_all = keep_command_memory();
    for (i, Detached { host, _uploads, _state }) in lists.into_iter().enumerate() {
        // The descriptor slots and the upload memory its commands named
        // (the state cleared as dropping it did, and kept for another).
        if let Some(mut state) = _state {
            state.clear();
            let mut spare = SPARE_STATES.lock().unwrap_or_else(|e| e.into_inner());
            if spare.len() < IDLE_MOST.0 {
                spare.push(state);
            }
        }
        drop(_uploads);
        if keep_all && !ran.contains(&i) {
            keep_idle(std::iter::once(host), 1);
            continue;
        }
        if !ran.contains(&i) {
            #[cfg(feature = "diagnostics")]
            crate::copystat::add(crate::copystat::C::HostListsNotRun, 1);
            continue;
        }
        if !keep_all && IDLE.lock().unwrap_or_else(|e| e.into_inner()).0.len() >= IDLE_MOST.0 {
            #[cfg(feature = "diagnostics")]
            crate::copystat::add(crate::copystat::C::HostListsOver, 1);
            continue;
        }
        // As the title's reset does: what the list kept for its commands
        // goes; and its allocators' leases.
        host.release();
        let bytes = host.scratch_kept();
        let mut idle = IDLE.lock().unwrap_or_else(|e| e.into_inner());
        let room = idle.0.len() < IDLE_MOST.0 && idle.1 + bytes <= IDLE_MOST.1;
        if keep_all && !room {
            KEPT[0].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        if keep_all || room {
            idle.0.push(Idle(host, bytes));
            idle.1 += bytes;
        } else {
            #[cfg(feature = "diagnostics")]
            crate::copystat::add(crate::copystat::C::HostListsOver, 1);
        }
    }
}

/// geneva (28 Dec 2026, `crate::turns::apart`): the `lists` of a submission, which run in their order, in two: those from
/// place `head` up to `end`, which are sent first; and the first `head` with those from `end` on, which are sent behind
/// them.
pub(crate) fn part(mut lists: Vec<Detached>, head: usize, end: usize) -> (Vec<Detached>, Vec<Detached>) {
    let rest = lists.split_off(end);
    let mut first = lists.split_off(head);
    stays_with(&mut lists, &mut first);
    lists.extend(rest);
    (first, lists)
}

/// geneva (28 Dec 2026): `moved` goes to the card ahead of `stays`, which the title gave its queue just before it. What a
/// title list keeps for its commands (upload memory, draw state) goes with its last part ([`detach_parts`]): where one begins
/// in `stays` and goes on in `moved`, that stays with the part that runs last now, or it would be used again before that has
/// run.
pub(crate) fn stays_with(stays: &mut [Detached], moved: &mut [Detached]) {
    let own = |lists: &[Detached]| lists.iter().map(|l| l._state.is_some()).collect::<Vec<_>>();
    if let Some(at) = kept_by(&own(stays), &own(moved))
        && let Some(last) = stays.last_mut()
    {
        last._state = moved[at]._state.take();
        last._uploads = std::mem::take(&mut moved[at]._uploads);
    }
}

/// [`stays_with`]: which of `moved` holds what the last of `stays` needs (`true`: a list that holds what its title list
/// keeps); none if that one has its own, or none of them has it.
fn kept_by(stays: &[bool], moved: &[bool]) -> Option<usize> {
    stays.last().filter(|&&own| !own).and_then(|_| moved.iter().position(|&own| own))
}

#[cfg(test)]
#[test]
fn what_a_title_list_keeps_stays_with_its_part_that_runs_last() {
    // A title list that begins in the first row and ends at the second list of the other, and one behind it.
    assert_eq!(kept_by(&[true, false], &[false, true, true]), Some(1));
    // The first row ends with a whole title list; the title list goes on behind the second row too; no first row.
    assert_eq!(kept_by(&[false, true], &[true]), None);
    assert_eq!(kept_by(&[false], &[false, false]), None);
    assert_eq!(kept_by(&[], &[true]), None);
}

/// A wait for a memory value recorded into list `this`: the list is cut
/// there (`crate::queue`). On the console the queue runs the
/// list up to the wait, stands there until the value is in memory, and
/// runs on; the list's bottom-of-pipe writes before the wait are done by
/// then, and other queues may be waiting for exactly those. So the
/// recording is cut here: the host list so far is closed and kept as a
/// part of its own ([`Part`]), the title's calls record into a new host
/// list from here on, and the wait stands before that one. A submission
/// then gives the queue the parts in order ([`detach_parts`]).
///
/// A wait before any work (the first call after a reset, or a wait right
/// after another) cuts nothing: it joins the waits before the current
/// host list.
///
/// The host list after a wait begins with no barrier: what another queue
/// wrote before the value, ordered on the console by the signal and the
/// wait alone, ran in an earlier `ExecuteCommandLists` call, whose
/// completion orders it (`crate::barriers`, the module header).
///
/// A bottom-of-pipe value write that a queue may wait for ends its host
/// list too ([`end_at_write`]), so that a waiter goes behind what was
/// recorded before the write and nothing after it.
fn cut(this: This, wait: ValueWait) {
    waited_at(&wait);
    if this.is_null() {
        return;
    }
    // SAFETY: the title passes one of our lists; a list is recorded by one
    // thread at a time and is not submitted while it records.
    let list = unsafe { &mut *this.cast_mut().cast::<List>() };
    let Some(current) = list.host.as_ref() else {
        return;
    };
    if current.untouched() {
        list.gate.push(wait);
        return;
    }
    let Some(fresh) = fresh_list(list.kind) else {
        // shortcut: without a new host list the wait stands before the part
        // it was recorded in.
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| tracing::warn!("command lists: no host list for the part after a wait; the wait moves to the part's start (said once)"));
        list.gate.push(wait);
        return;
    };
    // The title's queries open here go on in the next part.
    let open = crate::query::hand_over(current);
    current.close();
    static CUTS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    if CUTS.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 4 {
        tracing::debug!(parts = list.earlier.len() + 2, "command lists: a list is cut at a wait for a memory value");
    }
    if let Some(done) = list.host.replace(fresh) {
        let waits = std::mem::replace(&mut list.gate, vec![wait]);
        list.earlier.push(Part { waits, host: done });
    }
    list.cut_units = 0;
    // What the title set so far, on the new host list.
    if let Some(host) = list.host.as_ref() {
        list.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .replay(host);
        crate::query::take_over(host, open);
    }
}

/// The memory value waits have named, as the 8-byte words they read: a
/// bottom-of-pipe value write into one of them ends its host list
/// ([`end_at_write`]). The title waits for values in slots it keeps for
/// the purpose and writes them every frame (its cross-queue fences), so a
/// slot is named by the first frame's waits; a write into a slot no wait
/// has named yet counts when its flight has run, later than its place,
/// never earlier.
static WAITED: std::sync::Mutex<Option<std::collections::HashSet<u64>>> = std::sync::Mutex::new(None);

/// Notes the memory `wait` reads ([`WAITED`]).
fn waited_at(wait: &ValueWait) {
    let (address, bytes) = wait.place();
    if address == 0 {
        return;
    }
    let mut waited = WAITED.lock().unwrap_or_else(|e| e.into_inner());
    let words = waited.get_or_insert_with(Default::default);
    for word in (address as u64 & !7..address as u64 + bytes as u64).step_by(8) {
        words.insert(word);
    }
}

/// Whether a value wait has named any of the `bytes` at `address`
/// ([`WAITED`]).
fn waited(address: u64, bytes: usize) -> bool {
    let waited = WAITED.lock().unwrap_or_else(|e| e.into_inner());
    let Some(words) = waited.as_ref() else {
        return false;
    };
    (address & !7..address + bytes as u64).step_by(8).any(|word| words.contains(&word))
}

/// A bottom-of-pipe value write into memory a value wait has named
/// ([`WAITED`]), recorded into list `this`: on the console it is made when
/// the work recorded before it in the queue has run, and a queue waiting
/// for it goes on from there, while the work recorded after it runs on.
/// So the host list so far takes the write as its last thing, is closed
/// and kept as a part of its own ([`Part`], with no wait before the part
/// after it), and the title's calls record into a new host list from here
/// on, which takes what the title set so far, as at a wait ([`cut`]). The
/// submission sends the lists in groups, a fence signal behind each list
/// that ends at such a write (`crate::host::Host::submit`), and a queue
/// waiting for the value goes behind that signal.
///
/// With nothing recorded since a part that ended at a write, and no wait
/// between, the write joins that part: nothing lies between the two
/// places. Without a new host list the write stays in the host list it was
/// recorded in and counts when that one has run (said once, counted).
fn end_at_write(this: This, address: u64, what: Written, bytes: usize) {
    use crate::queues::{WRITE_ENDED, WRITE_JOINED, WRITE_NO_LIST, write};
    // SAFETY: the title passes one of our lists; a list is recorded by one
    // thread at a time and is not submitted while it records.
    let list = unsafe { &mut *this.cast_mut().cast::<List>() };
    let Some(current) = list.host.as_ref() else {
        return;
    };
    if list.gate.is_empty()
        && current.untouched()
        && let Some(last) = list.earlier.last()
        && last.host.ends_at_write()
    {
        defer_write_on(&last.host, address, what, bytes);
        write(WRITE_JOINED);
        return;
    }
    defer_write_on(current, address, what, bytes);
    let Some(fresh) = fresh_list(list.kind) else {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            tracing::warn!(
                "command lists: no host list for the part after a bottom-of-pipe write; it counts when its list has run \
                 (said once)"
            )
        });
        write(WRITE_NO_LIST);
        return;
    };
    // The title's queries open here go on in the next part.
    let open = crate::query::hand_over(current);
    current.end_at_write();
    current.close();
    static ENDS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    if ENDS.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 4 {
        tracing::debug!(
            parts = list.earlier.len() + 2,
            address = format_args!("{address:#x}"),
            "command lists: a host list ends at a bottom-of-pipe write a queue may wait for"
        );
    }
    if let Some(done) = list.host.replace(fresh) {
        let waits = std::mem::take(&mut list.gate);
        list.earlier.push(Part { waits, host: done });
    }
    list.cut_units = 0;
    // What the title set so far, on the new host list.
    if let Some(host) = list.host.as_ref() {
        list.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .replay(host);
        crate::query::take_over(host, open);
    }
    write(WRITE_ENDED);
}

/// Whether title list `list` recorded a wait for a memory value: then a
/// submission gives it to its queue part by part ([`detach_parts`]).
fn waits_in(list: &List) -> bool {
    !list.gate.is_empty() || list.earlier.iter().any(|p| !p.waits.is_empty())
}

/// Whether list `this` recorded a wait for a memory value (with waits cut
/// into lists).
pub(crate) fn cut_list(this: This) -> bool {
    if this.is_null() {
        return false;
    }
    // SAFETY: one of our lists, closed and submitted: nothing records
    // into it.
    waits_in(unsafe { &*this.cast::<List>() })
}

/// What a queue is given for submitted lists that were cut at their waits:
/// the waits it stands at, the host lists it runs once they are met, and
/// the order those run in.
pub(crate) type Parts = Vec<(Vec<ValueWait>, Vec<Detached>, Vec<usize>)>;

/// Takes the host sides of the submitted `lists`, part by part ([`cut`]),
/// and leaves each list a closed host list for its next reset, as
/// [`detach`] does. What comes back is in the order the queue runs it: a
/// new entry starts at every part that has waits; host lists without
/// waits join the entry before them. The list's upload memory and draw
/// state (its dynamic descriptor slots) go with its last part, which runs
/// last.
/// shortcut: a list the submission names a second time runs again only if
/// it has no wait and its host lists are in the entry being filled;
/// otherwise the second naming is dropped (logged once).
pub(crate) fn detach_parts(lists: &[This]) -> Parts {
    let mut parts: Parts = vec![(Vec::new(), Vec::new(), Vec::new())];
    // The lists taken: where its host lists are (entry, places), or none
    // for a list with a wait.
    let mut seen: Vec<(This, Option<(usize, Vec<usize>)>)> = Vec::new();
    for &this in lists {
        if this.is_null() {
            continue;
        }
        if let Some((_, at)) = seen.iter().find(|(t, _)| *t == this) {
            match at {
                Some((entry, places)) if entry + 1 == parts.len() => parts[*entry].2.extend_from_slice(places),
                _ => {
                    static ONCE: std::sync::Once = std::sync::Once::new();
                    ONCE.call_once(|| {
                        tracing::warn!(
                            "command lists: a list named twice by a submission that waits for memory values runs once \
                             (said once)"
                        )
                    });
                }
            }
            continue;
        }
        // SAFETY: the title passes one of its lists, ours, closed.
        let Some(fresh) = spare_list(unsafe { (*this.cast::<List>()).kind }) else {
            continue;
        };
        // SAFETY: one of our lists, closed and submitted: nothing records
        // into it until the title resets it.
        let list = unsafe { &mut *this.cast_mut().cast::<List>() };
        let Some(host) = list.host.replace(fresh) else {
            continue;
        };
        taking(list, list.earlier.first().map_or(&host, |part| &part.host));
        let earlier = std::mem::take(&mut list.earlier);
        list.cut_units = 0;
        let gate = std::mem::take(&mut list.gate);
        let uploads = std::mem::take(&mut *list.uploads.lock().unwrap_or_else(|e| e.into_inner()));
        let spare = spare_state();
        let state = std::mem::replace(&mut *list.state.lock().unwrap_or_else(|e| e.into_inner()), spare);
        let single = gate.is_empty() && earlier.iter().all(|part| part.waits.is_empty());
        let mut pieces: Vec<(Vec<ValueWait>, Detached)> = earlier
            .into_iter()
            .map(|part| {
                (
                    part.waits,
                    Detached {
                        host: part.host,
                        _uploads: Vec::new(),
                        _state: None,
                    },
                )
            })
            .collect();
        pieces.push((
            gate,
            Detached {
                host,
                _uploads: uploads,
                _state: Some(state),
            },
        ));
        let mut places = Vec::new();
        for (waits, detached) in pieces {
            if !waits.is_empty() {
                parts.push((waits, Vec::new(), Vec::new()));
            }
            let entry = parts.len() - 1;
            let (_, taken, order) = &mut parts[entry];
            let place = taken.len();
            order.push(place);
            taken.push(detached);
            places.push(place);
        }
        seen.push((this, single.then(|| (parts.len() - 1, places))));
    }
    // (The first entry is empty if the first list begins with a wait.)
    parts.retain(|(_, taken, _)| !taken.is_empty());
    parts
}
