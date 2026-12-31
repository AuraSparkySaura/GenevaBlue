/// geneva (Intel port, 2026-12-06): whether every indirect record is clamped before it is
/// executed, as the module's text says and as the base project did, in place of executed as the
/// title made it. Two early runs on an Intel Arc 140T: the device hung (no page fault)
/// in the first frame of the world in an indirect dispatch executed as made
/// ([compute 3592426e3e9142d8], whose record an earlier pass of the title's writes), the same with
/// every ray query given an empty structure: a record that asks more than the card can run.
/// `indirect_clamp`: `1` always, `0` never; default: on an Intel card only.
pub(crate) fn clamp_all() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let on = match larp_core::config::active().indirect_clamp {
            Some(on) => on,
            _ => host().is_some_and(|h| crate::mesh_rest::intel(&h.device)),
        };
        tracing::info!(on, "indirect records clamped before they are executed (indirect_clamp; default on an Intel card)");
        on
    })
}

/// geneva (overhead, 2026-12-10): the kinds of indirect execution whose records are executed as
/// the title made them while every other record is clamped ([`clamp_all`]):
/// `indirect_clamp_skip=<kinds>`, a comma list of `mesh` (PC kind 10), `draw` (0),
/// `indexed` (1), `draws` (all three) or the kinds' numbers; off when not set. Dispatches (2)
/// stay clamped whatever is asked: the two hangs at world load that made the clamp the Intel
/// default were in an indirect dispatch executed as made ([compute 3592426e3e9142d8]). In runs
/// of the first days (678 one-second lines) the clamp changed the counts of no record; each
/// clamp is one dispatch of ours and one global barrier, and between two mesh draws it also
/// takes the card from drawing to compute and back (3,036 a frame in one of them, about 2,350
/// of them in front of a draw). Bit k: PC kind k.
pub(crate) fn clamp_skipped(kind: u32) -> bool {
    static KINDS: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    let kinds = *KINDS.get_or_init(|| {
        let mut kinds = 0u32;
        if let Some(v) = larp_core::config::active().indirect_clamp_skip.as_deref() {
            for word in v.split(',').map(str::trim).filter(|w| !w.is_empty()) {
                kinds |= match word {
                    "mesh" | "10" => 1 << 10,
                    "draw" | "0" => 1,
                    "indexed" | "1" => 1 << 1,
                    "draws" => 1 | 1 << 1 | 1 << 10,
                    // geneva (overhead, 2026-12-11): plain dispatches too. Dispatches of programs
                    // with a group base, run in parts, and those of [`KEEP_CLAMPED`] stay clamped
                    // (`crate::draw`).
                    "dispatch" | "2" => 1 << 2,
                    // (24 Dec 2026: and those of programs with a group base whose record cannot pass the limit.)
                    "all" => 1 | 1 << 1 | 1 << 2 | 1 << 10 | 1 << BASED,
                    _ => {
                        tracing::warn!(word, "indirect_clamp_skip: not a kind left unclamped (mesh, draw, indexed, draws); dispatches stay clamped");
                        0
                    }
                };
            }
        }
        // (Said only when set: a run without the switch logs as before.)
        if larp_core::config::active().indirect_clamp_skip.is_some() {
            tracing::info!(
                mesh = kinds & 1 << 10 != 0,
                draw = kinds & 1 != 0,
                indexed = kinds & 1 << 1 != 0,
                dispatch = kinds & 1 << 2 != 0,
                "indirect records executed as made although the clamp is on (indirect_clamp_skip; off when not set; \
                 dispatches of programs with a group base, in parts or kept by hash always clamped)"
            );
        }
        kinds
    });
    kind < 32 && kinds & (1 << kind) != 0
}

/// The bit of [`clamp_skipped`] for dispatches of programs that take the number of their first group.
const BASED: u32 = 31;

/// geneva (overhead, 2026-12-11): dispatch programs that stay clamped although
/// `indirect_clamp_skip` names dispatches: the program of the two hangs at world load that made
/// the clamp the Intel default (CS_Primary_GatherVBuffer_WithFar), by hash.
/// And (23 Dec 2026) of CS_Primary_GatherCopy, whose record asks for 14,080 to 24,216 groups in a row.
const KEEP_CLAMPED: &[&str] = &["3592426e3e9142d8", "cfd83392ec9ae408"];

/// Whether a dispatch of the program with `hash` stays clamped whatever `indirect_clamp_skip` says.
pub(crate) fn keep_clamped(hash: &str) -> bool {
    KEEP_CLAMPED.contains(&hash)
}

/// Whether an execution of the kind goes unclamped now: as the switch says (`based`: a dispatch of a program that
/// takes the number of its first group, which the switch leaves clamped), or as a trial under way says. The flag
/// `checks_on` clamps all of them again, `checks_off` none but those kept by hash and those run in parts: about 190
/// records a frame were bounded in the runs of 23 Dec 2026, in 171 passes with a barrier each inside the lists and 148
/// ahead of them, and the counts of none changed.
///
/// Both count only once the world has settled (24 and 25 Dec 2026): the records that hung the card were run in the
/// first frame of a place, and a trial's flag that saved time stays on for the rest of the run. In 26 runs of four
/// days the clamp changed those of one program alone, kept by hash.
pub(crate) fn clamp_left_out(kind: u32, based: bool, over: bool) -> bool {
    static ON: crate::trial::Quick = crate::trial::Quick::new("checks_on");
    static OFF: crate::trial::Quick = crate::trial::Quick::new("checks_off");
    let switch = clamp_skipped(kind) && (!based || clamp_skipped(BASED));
    crate::frame::settled() && left_out(switch, ON.on(), OFF.on(), over)
}

/// `over`: the program's record can pass the host's limit. It is never left out: where it cannot be
/// run in parts it goes clamped.
fn left_out(switch: bool, on: bool, off: bool, over: bool) -> bool {
    !over && !on && (switch || off)
}

#[cfg(test)]
#[test]
fn the_checks_go_as_the_switch_or_a_trial_says() {
    assert!(!left_out(false, false, false, false) && left_out(true, false, false, false));
    assert!(left_out(false, false, true, false));
    assert!(!left_out(true, true, false, false) && !left_out(true, true, true, false), "checks_on has the last word");
    assert!(!left_out(false, false, true, true), "a record past the limit stays clamped");
    assert!(keep_clamped("3592426e3e9142d8") && keep_clamped("cfd83392ec9ae408") && !keep_clamped("0000000000000000"));
}

/// geneva (overhead): executions left unclamped by [`clamp_left_out`] since the last report.
pub(crate) static SKIPPED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// geneva (overhead, 2026-12-10): indirect records clamped in blocks (`clamp_batch`; off when
/// not set): `1` (or `draws`) for draws, indexed draws and mesh draws, `all` for indirect
/// dispatches too (not those run in parts). An execution of one record without a count buffer
/// whose record lies in a block the list clamped since its last barrier reads the block's clamped
/// copy: no clamp dispatch and no barrier of its own. Otherwise the clamp runs over a block of up
/// to [`BLOCK_RECORDS`] records from the asked one on, at the spacing the title's records of that
/// buffer were seen at ([`spacing`]), followed by the one barrier every clamp has. Each record of a
/// block is bounded as a clamp of its own bounds it; only the asked record charges the list's
/// budget ([`batch_clamp`]), so a record clamped ahead (perhaps not a record at all) can never
/// make a later one run empty. Every barrier recorded into the list ends its blocks
/// (`HostList::clamp_blocks_end`): a record a block holds was read by the block's clamp after the
/// barriers that order its writer before it, as the asked record's own clamp would read it.
/// Bit k: PC kind k.
pub(crate) fn batch_kinds() -> u32 {
    static KINDS: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *KINDS.get_or_init(|| {
        let kinds = match larp_core::config::active().clamp_batch.as_deref() {
            Some("1" | "on" | "draws") => 1 | 1 << 1 | 1 << 10,
            Some("all") => 1 | 1 << 1 | 1 << 2 | 1 << 10,
            _ => 0,
        };
        if larp_core::config::active().clamp_batch.is_some() {
            tracing::info!(
                draws = kinds & 1 != 0,
                dispatches = kinds & 1 << 2 != 0,
                "indirect records clamped in blocks, one clamp and one barrier for many executions (clamp_batch; \
                 off when not set)"
            );
        }
        kinds
    })
}

/// Whether [`batch_kinds`] holds any kind.
pub(crate) fn batching() -> bool {
    batch_kinds() != 0
}

/// The most records of a block, and of its bytes (one group of the clamp: one record costs it
/// as much as 64).
const BLOCK_RECORDS: u64 = 64;
const BLOCK_BYTES: u64 = 2048;
/// The most bytes of a list's indirect scratch buffer its blocks take: the buffer is made on 64
/// KiB and kept by the list across resets, and an execution's own clamp takes 12 to 20 bytes.
/// `clamp_room_kb` (geneva, 2026-12-12): another number of KiB, 48 to 4096; 48 when not set.
/// (One run, outdoors: 294 executions a frame clamped alone for want of this room.)
pub(crate) fn list_block_bytes() -> u64 {
    static BYTES: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *BYTES.get_or_init(|| {
        let asked = larp_core::config::active().clamp_room_kb;
        let kib = asked.filter(|k| (48..=4096).contains(k)).unwrap_or(48);
        if asked.is_some() {
            tracing::info!(kib, "indirect clamp blocks: a list's room for them (clamp_room_kb, 48 to 4096; 48 when not set)");
        }
        kib << 10
    })
}

/// geneva (overhead, 2026-12-12): what a barrier of the title's does to the blocks of clamped
/// records ([`batch_kinds`]): `clamp_keep`:
/// - `0` (or not set): every barrier ends every block, as before.
/// - `1`: one that orders execute-indirect after it ([`crate::barriers::Global::orders_indirect`])
///   ends every block; another ends only the blocks read from a buffer it names as written
///   before it. A record written after a block's clamp may be executed only behind a barrier that
///   orders execute-indirect after the write: until one comes, the block holds what the
///   execution may read. (The second part is for the few records the title executes with no
///   such barrier since a command that had them in a view it may write: 10 a frame in one run.)
/// - `2`: one that orders execute-indirect too ends only the blocks of the buffers it names.
///
/// Waits of the layer's own around copies, pipeline syncs, legacy barriers and anything not
/// understood end every block in each of them.
pub(crate) fn keep_mode() -> u32 {
    static MODE: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *MODE.get_or_init(|| {
        let mode = larp_core::config::active().clamp_keep.unwrap_or(0);
        if larp_core::config::active().clamp_keep.is_some() {
            tracing::info!(
                mode,
                "indirect clamp blocks kept over the title's barriers that cannot change what they hold (clamp_keep: \
                 0 never, 1 unless it orders execute-indirect, 2 unless it names their buffer; 0 when not set)"
            );
        }
        mode
    })
}
/// The widest spacing between records taken as one.
const MOST_SPACING: u64 = 4096;
/// Where `has_count` holds the records of a block that charge the budget (the asked ones).
const ASKED_SHIFT: u32 = 8;
// Both block paths ask only for the first record. Keep that invariant explicit.
const BLOCK_REQUEST: u32 = 1 << ASKED_SHIFT;

/// One block of clamped records in a list's indirect scratch buffer ([`bound_batched`]).
pub(crate) struct Block {
    /// The host buffer the records were read from (its raw pointer), their kind, and the
    /// clamp's bits for them ([`ONE_DIM`]).
    buffer: usize,
    kind: u32,
    how: u32,
    /// The first record's offset in that buffer, the records' spacing and their number.
    base: u64,
    stride: u64,
    records: u64,
    /// The title addresses the records were read from, their end left out ([`Block::meets`]).
    title: (u64, u64),
    /// Where the clamped records are: the scratch buffer and the first one's offset in it.
    dst: ID3D12Resource,
    dst_at: u64,
}

impl Block {
    /// The title addresses its records are read from.
    pub(crate) fn title(&self) -> (u64, u64) {
        self.title
    }

    /// Whether one of its records was read from title addresses `from..to`.
    pub(crate) fn meets(&self, (from, to): (u64, u64)) -> bool {
        self.title.0 < to && from < self.title.1
    }

    /// Where the clamped record at `offset` of `buffer` is, if this block holds it.
    pub(crate) fn holds(&self, buffer: usize, kind: u32, how: u32, offset: u64) -> Option<(ID3D12Resource, u64)> {
        if (self.buffer, self.kind, self.how) != (buffer, kind, how) {
            return None;
        }
        let from = offset.checked_sub(self.base)?;
        (from.is_multiple_of(self.stride) && from / self.stride < self.records).then(|| (self.dst.clone(), self.dst_at + from))
    }
}

/// geneva (overhead): blocks clamped, executions that read a block clamped before them, and
/// executions left to a clamp of their own because the list's blocks had taken their room
/// ([`list_block_bytes`]); then (`clamp_keep`) the title's barriers behind which a block
/// still stood, and those that ended one; since the last report.
pub(crate) static BATCH: [std::sync::atomic::AtomicU64; 5] = [const { std::sync::atomic::AtomicU64::new(0) }; 5];

/// The spacing seen between the title's records, by the title address of their buffer's start
/// and the kind: the greatest common divisor of the steps between two executions in a row of one
/// list on one buffer (one that falls under the kind's record is not taken).
static SPACING: std::sync::Mutex<Option<std::collections::HashMap<(u64, u32), u64>>> = std::sync::Mutex::new(None);

fn spacing_seen(start: u64, kind: u32, step: u64) {
    let Some(min) = min_stride(kind).map(u64::from) else { return };
    if step < min || !step.is_multiple_of(4) || step > MOST_SPACING {
        return;
    }
    let mut map = SPACING.lock().unwrap_or_else(|e| e.into_inner());
    let map = map.get_or_insert_with(Default::default);
    if map.len() > 4096 {
        map.clear();
    }
    let gcd = |mut a: u64, mut b: u64| {
        while b != 0 {
            (a, b) = (b, a % b);
        }
        a
    };
    let joined = map.get(&(start, kind)).map_or(step, |&had| gcd(had, step));
    if joined >= min && joined.is_multiple_of(4) {
        map.insert((start, kind), joined);
    }
}

fn spacing(start: u64, kind: u32) -> Option<u64> {
    SPACING.lock().unwrap_or_else(|e| e.into_inner()).as_ref()?.get(&(start, kind)).copied()
}

fn block_source(mut source: String) -> Option<String> {
    let asked = format!("id.x < (has_count >> {ASKED_SHIFT}u)");
    let edits = [
        ("    costs[gi] = cost;\n".to_owned(), format!("    costs[gi] = ({asked}) ? cost : 0u;\n")),
        ("    if (active && rkind > 2) {\n".to_owned(), format!("    if (active && rkind > 2 && {asked}) {{\n")),
        (
            "        InterlockedAdd(budget[6], 1u, noted);\n        if (changed) {\n".to_owned(),
            format!(
                "        bool asked_lane = {asked};\n        if (asked_lane) {{\n            InterlockedAdd(budget[6], 1u, noted);\n        }}\n        if (changed && asked_lane) {{\n"
            ),
        ),
        ("        if (cut_x != 0) {\n".to_owned(), format!("        if (cut_x != 0 && {asked}) {{\n")),
    ];
    for (from, to) in &edits {
        if source.matches(from.as_str()).count() != 1 {
            tracing::warn!(from, "clamp_batch: the clamp's program is not as expected; records clamped one by one");
            return None;
        }
        source = source.replace(from.as_str(), to);
    }
    Some(source)
}

/// The clamp of [`batch_kinds`]: the clamp's program with only the records below `has_count >>
/// ASKED_SHIFT` charged to the budget and counted in its notes. Made from [`SOURCE`] by exact
/// replacements; `None` (logged once) if one of them does not match.
fn batch_clamp() -> Option<&'static Clamp> {
    static CLAMP: std::sync::OnceLock<Option<Clamp>> = std::sync::OnceLock::new();
    CLAMP
        .get_or_init(|| {
            if larp_core::config::active().arc_single_charge.unwrap_or(false) {
                let optimized = format!("#define SINGLE_CHARGE 1\n{}", source());
                match make_from(&host()?.device, &optimized) {
                    Ok(c) => {
                        tracing::info!("arc.batch single-charge blocks active");
                        return Some(c);
                    }
                    Err(e) => tracing::warn!(error = %e, "arc.batch using the original block clamp"),
                }
            }
            let source = block_source(source())?;
            let device = &host()?.device;
            match make_from(device, &source) {
                Ok(c) => Some(c),
                Err(e) => {
                    tracing::warn!(error = %e, "clamp_batch: no block clamp; records clamped one by one");
                    None
                }
            }
        })
        .as_ref()
}
