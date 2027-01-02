use super::*;

pub(super) fn single_source(text: &str) -> String {
    format!("#define SINGLE_RECORD 1\n#define SINGLE_CHARGE 1\n{text}")
}

fn use_single(records: u32, enabled: bool) -> bool {
    enabled && records == 1
}

/// A counted singleton has either zero or one active lane. A split dispatch
/// still reads just one source record. Never use this pipeline for a block
/// or for a multi-record list, even if its GPU count might be one.
pub(super) fn for_records(records: u32) -> Option<&'static Clamp> {
    static ONE: std::sync::OnceLock<Option<Clamp>> = std::sync::OnceLock::new();
    if use_single(records, larp_core::config::active().arc_single_record.unwrap_or(false)) {
        let one = ONE.get_or_init(|| {
            match make_from(&host()?.device, &single_source(&source())) {
                Ok(c) => {
                    tracing::info!("arc.single one-record validation active");
                    Some(c)
                }
                Err(e) => {
                    tracing::warn!(error = %e, "arc.single using standard validation");
                    None
                }
            }
        });
        if let Some(c) = one {
            return Some(c);
        }
    }
    clamp()
}

pub(super) fn clamp() -> Option<&'static Clamp> {
    static CLAMP: std::sync::OnceLock<Option<Clamp>> = std::sync::OnceLock::new();
    CLAMP
        .get_or_init(|| match make() {
            Ok(c) => Some(c),
            Err(e) => {
                tracing::warn!(error = %e, "no argument clamp: indirect execution dropped");
                None
            }
        })
        .as_ref()
}

/// The clamp's pipeline: one of our own that any run can make, for what
/// the host says of itself in a pipeline's cached blob
/// (`crate::pipeline::blobs`).
pub(crate) fn own_pipeline() -> Option<&'static ID3D12PipelineState> {
    clamp().map(|c| &c.pso)
}

pub(super) fn make() -> windows::core::Result<Clamp> {
    let device = &host().ok_or_else(windows::core::Error::empty)?.device;
    make_for(device)
}

pub(super) fn make_for(device: &ID3D12Device) -> windows::core::Result<Clamp> {
    // (geneva, Intel port: the one-dimensional bound, `one_d_groups`; without one, no record passes it.)
    make_from(device, &source())
}

/// The clamp compiled from `source`.
pub(super) fn make_from(device: &ID3D12Device, source: &str) -> windows::core::Result<Clamp> {
    let mut code: Option<ID3DBlob> = None;
    let mut errors: Option<ID3DBlob> = None;
    // SAFETY: the source and names live through the call; out pointers ours.
    let compiled = unsafe {
        D3DCompile(
            source.as_ptr().cast(),
            source.len(),
            s!("clamp"),
            None,
            None,
            s!("main"),
            s!("cs_5_1"),
            0,
            0,
            &mut code,
            Some(&mut errors),
        )
    };
    if let Err(e) = compiled {
        if let Some(errors) = errors {
            // SAFETY: the blob's own bytes.
            let text = unsafe {
                std::slice::from_raw_parts(
                    errors.GetBufferPointer().cast::<u8>(),
                    errors.GetBufferSize(),
                )
            };
            tracing::warn!("argument clamp: its shader did not compile: {}", String::from_utf8_lossy(text));
        }
        return Err(e);
    }
    let code = code.ok_or_else(windows::core::Error::empty)?;
    let root = root_signature(device)?;
    // SAFETY: the blob's own bytes.
    unsafe {
        let bytes =
            std::slice::from_raw_parts(code.GetBufferPointer().cast::<u8>(), code.GetBufferSize());
        let pso = device.CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
            pRootSignature: std::mem::transmute_copy(&root),
            CS: D3D12_SHADER_BYTECODE {
                pShaderBytecode: bytes.as_ptr().cast(),
                BytecodeLength: bytes.len(),
            },
            ..Default::default()
        })?;
        Ok(Clamp { root, pso })
    }
}

/// Constants b0 (six words), SRVs t0..t1, and UAVs u0..u1.
pub(super) fn root_signature(device: &ID3D12Device) -> windows::core::Result<ID3D12RootSignature> {
    crate::host::root_signature_from_params(
        device,
        &[
            crate::host::root_param_constants(0, 6),
            crate::host::root_param_descriptor(D3D12_ROOT_PARAMETER_TYPE_SRV, 0),
            crate::host::root_param_descriptor(D3D12_ROOT_PARAMETER_TYPE_SRV, 1),
            crate::host::root_param_descriptor(D3D12_ROOT_PARAMETER_TYPE_UAV, 0),
            crate::host::root_param_descriptor(D3D12_ROOT_PARAMETER_TYPE_UAV, 1),
        ],
    )
}

/// Minimum record byte stride for a supported PC indirect argument `kind`.
pub(super) fn min_stride(kind: u32) -> Option<u32> {
    match kind {
        0 => Some(16),
        1 => Some(20),
        2 | 10 => Some(12),
        _ => None,
    }
}

/// Validates record alignment and returns the scratch byte size `stride * records`.
pub(super) fn validate_layout(
    (kind, stride, records): (u32, u32, u32),
    src_offset: u64,
    count_offset: Option<u64>,
) -> Option<u64> {
    let min = min_stride(kind)?;
    if stride < min || !stride.is_multiple_of(4) || !src_offset.is_multiple_of(4) {
        return None;
    }
    if count_offset.is_some_and(|off| !off.is_multiple_of(4)) {
        return None;
    }
    let bytes = u64::from(stride).checked_mul(u64::from(records))?;
    (bytes <= u64::from(u32::MAX)).then_some(bytes)
}

/// The parts [`bound_split`] makes of a dispatch, the most groups of each,
/// and the bytes between them.
pub(crate) const SPLIT: u32 = 2;
pub(crate) const PART: u32 = 65_535;
pub(crate) const PART_BYTES: u64 = 12;

/// A split still validates the original count and writes both records. If the
/// x limit fits the first record, the second record always has zero groups.
pub(crate) fn split_commands(limit: Option<u32>, tag: u32) -> u32 {
    match limit {
        Some(1..=PART) if !TRAILS.contains(&tag) => 1,
        _ => SPLIT,
    }
}

// Counts recorded commands, not completed runs of a replayed command list.
pub(crate) static OMITTED_TAILS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Records, in `list`, the non-destructive clamp of the record at `src` of
/// one dispatch that a program with a group base runs
/// (`larp_shader::emit::USER_GROUP_BASE`), one of [`OVER`], into a
/// device-local scratch buffer ([`record_clamp_at`]): [`SPLIT`]
/// records follow each
/// other in the scratch buffer, of which the first has the first [`PART`]
/// groups in x and the next the ones after (empty if there are none). The
/// console runs 115,200 groups in one dispatch (the title's final
/// gather of indirect light: 8 for each 16x16 tile of 2560x1440); clamped
/// to what the host runs, the tiles at the bottom of the screen kept what
/// they showed before. The scratch buffer, and where in it the records are.
/// (geneva, Intel port: with the one-dimensional bound, [`one_d_groups`]; `tag` names the program in its note.)
pub(crate) fn bound_split(list: &HostList, src: (&ID3D12Resource, u64), tag: u32) -> Option<(ID3D12Resource, u64)> {
    let spec = (2, 12, 1);
    validate_layout(spec, src.1, None)?;
    let (c, budget) = (for_records(spec.2)?, list.budget()?);
    let bytes = u64::from(SPLIT) * PART_BYTES;
    let (dst, at) = list.indirect_slot(bytes)?;
    let how = IN_PARTS | one_dim_of(tag);
    clamp_into_at(list, c, (&dst, at), budget, src, None, spec, how, tag).then_some((dst, at))
}

/// The report's line of what the clamp saw since the last one: the largest mesh record, the mesh
/// groups a frame, how much of a list's budget the heaviest list spent and how many spent all of
/// it, and the records bounded a frame with those whose counts the clamp changed.
pub(crate) fn stats_line(mesh_largest: u64, mesh_groups: f64, spent_percent: f64, full: u64, bounded: f64, changed: f64) -> String {
    format!(
        "indirect: the largest mesh record asked {mesh_largest} groups (run: at most 65535), {mesh_groups:.0} mesh groups asked a frame; \
         the heaviest list spent {spent_percent:.2}% of its budget, {full} lists spent all of it (their later records ran empty); \
         {bounded:.1} records bounded a frame, the counts of {changed:.2} of them changed"
    )
}

/// The words of a list's budget buffer the clamp writes: the budget spent (0), its notes on mesh
/// records (1, 2), GatherCopy cuts and peak (3, 4), records bounded (5, 6), the check of records executed as made (7 to 9),
/// the one-dimensional dispatches run empty (10 to 12), and what its two general bounds ran empty
/// (13 to 15, [`bounds_cut`]). Zeroed before a list's first clamp and copied back at its end.
pub(crate) const NOTE_WORDS: usize = 16;

/// Since the start: dispatches run empty for asking more groups than the bound, the most groups
/// one asked, records run empty because their list's budget was spent, and lines said.
static BOUNDS_CUT: [std::sync::atomic::AtomicU64; 4] = [const { std::sync::atomic::AtomicU64::new(0) }; 4];

/// What a list's last run left in words 13 to 15: work the clamp's bounds ran empty. A record cut
/// here is either what nothing wrote or work of the title's that the bounds are too small for, and
/// only the size tells them apart, so every one is counted and the first sixteen lists are said.
pub(crate) fn bounds_cut(over_groups: u32, most: u32, past_budget: u32) {
    use std::sync::atomic::Ordering::Relaxed;
    if over_groups == 0 && past_budget == 0 {
        return;
    }
    BOUNDS_CUT[0].fetch_add(u64::from(over_groups), Relaxed);
    BOUNDS_CUT[1].fetch_max(u64::from(most), Relaxed);
    BOUNDS_CUT[2].fetch_add(u64::from(past_budget), Relaxed);
    if BOUNDS_CUT[3].fetch_add(1, Relaxed) < 16 {
        let (groups, budget) = bounds();
        tracing::warn!("{}", bounds_cut_text(over_groups, most, past_budget, groups, budget));
    }
}

/// The line of [`bounds_cut`].
fn bounds_cut_text(over_groups: u32, most: u32, past_budget: u32, groups: u32, budget: u32) -> String {
    let most = if most == u32::MAX { "4,294,967,295 or more".to_owned() } else { most.to_string() };
    format!(
        "indirect: a list ran work empty at the clamp's bounds: {over_groups} dispatches asked more than {groups} groups \
         in all or more than the host allows in a dimension (the most asked: {most}; indirect_groups), {past_budget} \
         records came after the list's budget of {budget} was spent (indirect_budget_log2). Sizes near the bound are \
         the title's work cut short; sizes far past it are records nothing wrote"
    )
}

/// The clamp's bounds when no setting names others: 2^20 groups a dispatch and 2^27 units of work a
/// list (a vertex instance or a thread is one; a group counts as 64, a mesh group as 128).
const GROUPS: u32 = 1 << 20;
const BUDGET_LOG2: u32 = 27;

/// The bounds a run's settings ask for: the most groups of one indirect dispatch, and a list's
/// budget of indirect work.
///
/// A record nothing wrote (its writer was skipped, dropped or mistranslated) holds what the
/// memory held, and the clamp lets it run up to these bounds. They were chosen on a fast card,
/// where a million groups end in well under a second. On an integrated card the same record runs
/// past the time the system gives a card before it resets the device (a run ended inside an
/// indirect dispatch that had not come back after 20 s). So a slow card is given smaller ones:
/// - `indirect_groups`: 1 to 2^20 groups a dispatch; more run empty. Unset or 0: 2^20.
/// - `indirect_budget_log2`: 16 to 27, the budget is 2 to that power. Unset: 27.
///
/// A value outside its range is the nearest end of it: a bound is never widened past what the
/// clamp's arithmetic was written for, and never made so small that every record runs empty.
fn bounds_of(groups: Option<u32>, budget_log2: Option<u32>) -> (u32, u32) {
    let groups = match groups {
        None | Some(0) => GROUPS,
        Some(n) => n.min(GROUPS),
    };
    let log2 = budget_log2.unwrap_or(BUDGET_LOG2).clamp(16, BUDGET_LOG2);
    (groups, 1 << log2)
}

/// This run's bounds ([`bounds_of`]), said once where they are not the defaults.
fn bounds() -> (u32, u32) {
    static BOUNDS: std::sync::OnceLock<(u32, u32)> = std::sync::OnceLock::new();
    *BOUNDS.get_or_init(|| {
        let p = larp_core::config::active();
        let bounds = bounds_of(p.indirect_groups, p.indirect_budget_log2);
        if bounds != bounds_of(None, None) {
            tracing::info!(
                groups_a_dispatch = bounds.0,
                work_a_list = bounds.1,
                "indirect: the clamp's bounds are this run's (indirect_groups, indirect_budget_log2): a dispatch that asks more groups runs empty, and a list's records past its budget run empty"
            );
        }
        bounds
    })
}

/// A list's budget of indirect work in this run.
pub(crate) fn list_budget() -> u32 {
    bounds().1
}

/// The clamp's program with this run's bounds in it.
pub(crate) fn source() -> String {
    let (groups, budget) = bounds();
    with_bounds(SOURCE, one_d_groups().unwrap_or(u32::MAX), groups, budget)
}

/// `source` with its three named bounds given their values.
fn with_bounds(source: &str, one_d: u32, groups: u32, budget: u32) -> String {
    source
        .replace("ONE_D_GROUPS", &format!("{one_d}u"))
        .replace("MOST_GROUPS", &format!("{groups}u"))
        .replace("LIST_BUDGET", &format!("{budget}u"))
}

#[cfg(test)]
mod bounds_tests {
    use super::{SOURCE, bounds_cut_text, bounds_of, with_bounds};

    #[test]
    fn only_omit_the_tail_proved_empty_by_the_x_limit() {
        for limit in [None, Some(0), Some(65_536), Some(u32::MAX)] {
            assert_eq!(super::split_commands(limit, 1), 2);
        }
        for limit in [1, 14_080, 65_535] {
            assert_eq!(super::split_commands(Some(limit), 1), 1);
            assert!(super::TRAILS.iter().all(|&tag| super::split_commands(Some(limit), tag) == 2));
        }
    }

    /// The system's compiler takes the program as the layer finishes it: no card is needed.
    fn compiles(source: &str) -> Result<(), String> {
        use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
        use windows::Win32::Graphics::Direct3D::ID3DBlob;
        use windows::core::s;
        let (mut code, mut errors): (Option<ID3DBlob>, Option<ID3DBlob>) = (None, None);
        // SAFETY: the source lives through the call; the out pointers are ours.
        let done = unsafe {
            D3DCompile(source.as_ptr().cast(), source.len(), s!("clamp"), None, None, s!("main"), s!("cs_5_1"), 0, 0, &mut code, Some(&mut errors))
        };
        done.map_err(|e| match errors {
            // SAFETY: the blob's own bytes.
            Some(b) => String::from_utf8_lossy(unsafe { std::slice::from_raw_parts(b.GetBufferPointer().cast::<u8>(), b.GetBufferSize()) }).into_owned(),
            None => e.to_string(),
        })
    }

    #[test]
    fn the_program_compiles_with_the_default_bounds_and_with_a_slow_cards() {
        assert_eq!(compiles(&with_bounds(SOURCE, u32::MAX, 1 << 20, 1 << 27)), Ok(()));
        assert_eq!(compiles(&with_bounds(SOURCE, 8_160, 65_536, 1 << 16)), Ok(()));
        assert!(compiles(SOURCE).is_err(), "unfinished, its bounds are names the compiler does not know");
    }

    #[test]
    fn one_charge_block_compiles_for_both_bound_profiles() {
        assert_eq!(super::super::BLOCK_REQUEST >> super::super::ASKED_SHIFT, 1);
        for cap in [14_080, u32::MAX] {
            let code = format!("#define SINGLE_CHARGE 1\n{}", with_bounds(SOURCE, cap, 65_536, 1 << 24));
            assert_eq!(compiles(&code), Ok(()));
        }
    }

    #[test]
    fn single_record_only_and_both_limit_profiles_compile() {
        for records in [0, 1, 2, 63, 64, 65, u32::MAX] {
            assert_eq!(super::use_single(records, true), records == 1);
            assert!(!super::use_single(records, false));
        }
        for cap in [14_080, u32::MAX] {
            let text = with_bounds(SOURCE, cap, 65_536, 1 << 24);
            assert_eq!(compiles(&super::single_source(&text)), Ok(()));
        }
    }

    #[test]
    fn the_stats_line_gives_sizes_budget_and_changes() {
        let line = super::stats_line(1_240, 5_310.4, 3.127, 0, 412.6, 1.25);
        assert_eq!(line, "indirect: the largest mesh record asked 1240 groups (run: at most 65535), 5310 mesh groups asked a frame; the heaviest list spent 3.13% of its budget, 0 lists spent all of it (their later records ran empty); 412.6 records bounded a frame, the counts of 1.25 of them changed");
    }

    #[test]
    fn work_run_empty_at_a_bound_is_said_with_the_sizes_that_tell_garbage_from_the_titles_work() {
        let line = bounds_cut_text(2, 70_000, 0, 65_536, 1 << 27);
        assert!(line.contains("2 dispatches asked more than 65536 groups") && line.contains("the most asked: 70000;"), "{line}");
        let line = bounds_cut_text(1, u32::MAX, 3, 1 << 20, 1 << 24);
        assert!(line.contains("4,294,967,295 or more") && line.contains("3 records came after the list's budget of 16777216"), "{line}");
    }

    #[test]
    fn without_settings_the_bounds_are_the_ones_the_clamp_always_had() {
        assert_eq!(bounds_of(None, None), (1 << 20, 1 << 27));
        assert_eq!(bounds_of(Some(0), None), (1 << 20, 1 << 27), "0 asks for no bound of one's own");
    }

    #[test]
    fn a_slow_cards_bounds_are_taken_as_given_within_their_ranges() {
        assert_eq!(bounds_of(Some(65_536), Some(24)), (65_536, 1 << 24));
        assert_eq!(bounds_of(Some(1), Some(16)), (1, 1 << 16));
    }

    #[test]
    fn a_bound_is_never_widened_and_never_made_useless() {
        assert_eq!(bounds_of(Some(u32::MAX), Some(31)), (1 << 20, 1 << 27));
        assert_eq!(bounds_of(Some(4_096), Some(0)), (4_096, 1 << 16));
    }

    #[test]
    fn the_program_names_each_bound_once_and_none_is_left_unnamed() {
        for name in ["ONE_D_GROUPS", "MOST_GROUPS", "LIST_BUDGET"] {
            assert_eq!(SOURCE.matches(name).count(), 1, "{name}");
        }
        let made = with_bounds(SOURCE, 8_160, 65_536, 1 << 24);
        assert!(made.contains("static const uint ONE_D = 8160u;"));
        assert!(made.contains("static const uint GROUPS = 65536u;"));
        assert!(made.contains("static const uint BUDGET = 16777216u;"));
        assert!(!made.contains("ONE_D_GROUPS") && !made.contains("MOST_GROUPS") && !made.contains("LIST_BUDGET"));
    }
}

/// geneva (Intel port, 2026-12-06): the most groups in x of an indirect dispatch of a program that
/// takes its first group's number (`larp_shader::emit::USER_GROUP_BASE`): one-dimensional, its
/// count some groups for each tile of the render size by its writer's arithmetic (at most the
/// render size's pixels / 32 among the programs read, [`OVER`]). A record that asks more is not
/// what its writer made, and it runs empty ([`bound_based`], [`bound_split`]): the clamp's own
/// bounds let 65,535 groups through (131,070 in parts), and on an Intel Arc 140T that many groups
/// of a lighting program do not end before the host resets the device. In an early run the
/// device hung in the first dispatch of [compute 5dc3b25986622949] (an indirect dispatch of a
/// program with a group base, which writes half the render size), ten seconds after its first
/// bind; the run before it ended twelve seconds after the same program's first bind.
/// `indirect_one_d=<groups>` (`0`: no bound); default: 32,768 on an Intel card (the pixels
/// of 960x544 / 16: raise it with the render size), none on any other.
pub(crate) fn one_d_groups() -> Option<u32> {
    static GROUPS: std::sync::OnceLock<Option<u32>> = std::sync::OnceLock::new();
    *GROUPS.get_or_init(|| {
        let groups = match larp_core::config::active().indirect_one_d {
            Some(0) => None,
            Some(n) => Some(n),
            None => host().is_some_and(|h| crate::mesh_rest::intel(&h.device)).then_some(32_768),
        };
        tracing::info!(
            ?groups,
            "indirect dispatches of programs with a group base: the most groups in x, more run empty (indirect_one_d; \
             default 32,768 on an Intel card)"
        );
        groups
    })
}

/// The first eight digits of `CS_Primary_GatherCopy` (cfd83392ec9ae408), which copies the light probes'
/// gather to the screen's tiles.
const GATHER: u32 = 0xcfd8_3392;

/// The first eight digits of `CS_TrailMapBlitBlurCombineFade_indirect` (0f303afc7d91c03a) and, since 2 Jan 2027, of
/// `CS_TrailMapDepthBlurMasked_Indirect` (c214b314ab910fcc), which ran empty four times in 3.4 hours: the map of tracks and
/// trodden ground, 2,048 by 2,048 in tiles of 8, moved with the player and smoothed. It asks for the tiles in use, and
/// after a jump (a cut, a load, a fast car) for all of them: 65,536, one more than one dispatch runs. Under the bound of
/// 32,768 it ran empty then, 16 times and more in the 88 minutes of 24 Dec 2026, and the ground kept the tracks of
/// the place before. So it is out of that bound and runs in two parts; the clamp's general bounds still hold for it.
pub(super) const TRAILS: [u32; 2] = [0x0f30_3afc, 0xc214_b314];

/// [`ONE_DIM`] where the one-dimensional bound ([`one_d_groups`]) holds for the program `tag`.
///
/// `indirect_gather = whole` (22 Dec 2026) leaves [`GATHER`] out of it: at 640x352 it asks for 14,088 to
/// 24,216 groups of its own right, and under a bound of 14,080 ran empty 1,203 to 9,041 times a run, which
/// leaves outdoor bounce light stale. The clamp's general bounds still hold for it. The trial flag
/// `gather_bound` puts it back under the bound, to be timed.
pub(crate) fn one_dim_of(tag: u32) -> u32 {
    static WHOLE: std::sync::LazyLock<bool> =
        std::sync::LazyLock::new(|| larp_core::config::active().indirect_gather.as_deref() == Some("whole"));
    one_dim(one_d_groups().is_some(), *WHOLE && !crate::trial::flag("gather_bound"), tag)
}

fn one_dim(bounded: bool, whole: bool, tag: u32) -> u32 {
    if bounded && !TRAILS.contains(&tag) && !(whole && tag == GATHER) { ONE_DIM } else { 0 }
}

#[test]
fn only_the_gather_s_copy_is_let_out_of_the_bound_and_only_when_asked() {
    assert_eq!(one_dim(true, true, GATHER), 0);
    assert_eq!(one_dim(true, false, GATHER), ONE_DIM);
    assert_eq!(one_dim(true, true, GATHER ^ 1), ONE_DIM);
    assert_eq!(one_dim(true, true, 0), ONE_DIM);
    assert!(TRAILS.iter().all(|&tag| one_dim(true, false, tag) == 0));
    assert_eq!(one_dim(false, true, GATHER ^ 1), 0);
}

/// geneva (Intel port): [`bound`] for the one record of an indirect dispatch of a program with a
/// group base, with the one-dimensional bound ([`one_d_groups`]); `tag` names the program in its
/// note ([`ONE_D_CUT`]).
pub(crate) fn bound_based(
    list: &HostList,
    spec: (u32, u32, u32),
    src: (&ID3D12Resource, u64),
    tag: u32,
) -> Option<(ID3D12Resource, u64)> {
    let bytes = validate_layout(spec, src.1, None)?;
    let (c, budget) = (for_records(spec.2)?, list.budget()?);
    let (dst, at) = list.indirect_slot(bytes)?;
    let how = one_dim_of(tag);
    clamp_into_at(list, c, (&dst, at), budget, src, None, spec, how, tag).then_some((dst, at))
}

/// geneva (Intel port): from the budget words 10 to 12 of the lists' last runs: the
/// one-dimensional dispatches run empty for asking more than [`one_d_groups`] (since the last
/// report, and since the start), the most groups one asked, and the tag of a program one of them
/// was of (its hash's first eight digits).
pub(crate) static ONE_D_CUT: [std::sync::atomic::AtomicU64; 4] = [const { std::sync::atomic::AtomicU64::new(0) }; 4];

/// The requested records cut by the x cap with the GatherCopy tag, and their
/// largest x count. Read on list reuse, just like ONE_D_CUT.
pub(crate) static GATHER_CUT: [std::sync::atomic::AtomicU64; 2] = [const { std::sync::atomic::AtomicU64::new(0) }; 2];

pub(crate) fn gather_cuts(count: u32, peak: u32) {
    use std::sync::atomic::Ordering::Relaxed;
    if count != 0 {
        GATHER_CUT[0].fetch_add(u64::from(count), Relaxed);
        GATHER_CUT[1].fetch_max(u64::from(peak), Relaxed);
    }
}

/// The lists' notes of one-dimensional dispatches run empty ([`ONE_D_CUT`]), as a list's last run
/// left them: counted, and the first four of each program said.
pub(crate) fn one_d_cut(cut: u32, most: u32, tag: u32) {
    use std::sync::atomic::Ordering::Relaxed;
    if cut == 0 {
        return;
    }
    ONE_D_CUT[0].fetch_add(u64::from(cut), Relaxed);
    ONE_D_CUT[2].fetch_max(u64::from(most), Relaxed);
    ONE_D_CUT[3].store(u64::from(tag), Relaxed);
    ONE_D_CUT[1].fetch_add(u64::from(cut), Relaxed);
    static SAID: std::sync::Mutex<std::collections::BTreeMap<u32, u32>> = std::sync::Mutex::new(std::collections::BTreeMap::new());
    let first = {
        let mut said = SAID.lock().unwrap_or_else(|e| e.into_inner());
        let n = said.entry(tag).or_default();
        *n = n.saturating_add(1);
        *n <= 4
    };
    if first {
        tracing::warn!(
            cut,
            most_groups_asked = most,
            program = format_args!("{tag:08x}"),
            bound = ?one_d_groups(),
            "indirect: a list ran dispatches of programs with a group base empty, their records asked more groups than \
             the bound (indirect_one_d); a program one of them was of, by its hash's first eight digits"
        );
    }
}
