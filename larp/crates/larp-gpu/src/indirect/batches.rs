/// geneva (overhead): an execution of one record of `kind` without a count buffer, at `offset` of
/// `src` (the title's buffer starts at `start`, and `room` bytes of it and of the host buffer
/// follow the record), with [`batch_kinds`] on: its record in a block of `list`'s clamped
/// records. From a block clamped earlier when one holds it (nothing recorded), else from a block
/// clamped now (a clamp and its barrier). `based`: a dispatch of a program with a group base
/// ([`bound_based`]'s bound, its program's `tag` for the notes). The scratch buffer, where the
/// record is in it, and whether a clamp was recorded; `None` for a clamp of the record's own
/// ([`bound`], [`bound_based`]).
#[allow(clippy::too_many_arguments)]
pub(crate) fn bound_batched(
    list: &HostList,
    kind: u32,
    stride: u32,
    (src, offset): (&ID3D12Resource, u64),
    (start, room): (u64, u64),
    based: bool,
    tag: u32,
) -> Option<(ID3D12Resource, u64, bool)> {
    use std::sync::atomic::Ordering::Relaxed;
    use windows::core::Interface;
    if batch_kinds() & 1u32.checked_shl(kind).unwrap_or(0) == 0 {
        return None;
    }
    let buffer = src.as_raw() as usize;
    let how = if based { one_dim_of(tag) } else { 0 };
    let tag = if based { tag } else { 0 };
    if let Some(step) = list.clamp_follow(buffer, kind, offset) {
        spacing_seen(start, kind, step);
    }
    // Ahead of the list, while nothing in it may have written the record ([`ahead_on`]).
    // (A trial of the flag `no_ahead` times the frames without: `crate::trial`.)
    let ahead = ahead_on() && !crate::trial::flag("no_ahead") && {
        let at = start + offset;
        let stored = list.has_changed((at, at + u64::from(stride)));
        if stored != 0 {
            AHEAD[2].fetch_add(1, Relaxed);
            REFUSED[usize::from(stored)].fetch_add(1, Relaxed);
        }
        stored == 0
    };
    if ahead && let Some((dst, at)) = list.ahead_find(buffer, kind, how, offset) {
        AHEAD[1].fetch_add(1, Relaxed);
        return Some((dst, at, false));
    }
    if let Some((dst, at)) = list.clamp_block_find(buffer, kind, how, offset) {
        BATCH[1].fetch_add(1, Relaxed);
        return Some((dst, at, false));
    }
    let min = u64::from(min_stride(kind)?);
    let step = spacing(start, kind).filter(|&s| s >= min && s.is_multiple_of(4)).unwrap_or(u64::from(stride));
    if step < min || !step.is_multiple_of(4) {
        return None;
    }
    let records = BLOCK_RECORDS.min(BLOCK_BYTES / step).min(room / step);
    if records < 2 {
        return None;
    }
    let bytes = records * step;
    let spec = (kind, step as u32, records as u32);
    validate_layout(spec, offset, None)?;
    let c = batch_clamp()?;
    if !list.clamp_block_room(bytes) {
        BATCH[2].fetch_add(1, Relaxed);
        return None;
    }
    let title = (start + offset, start + offset + bytes);
    // (The records clamped with the asked one must be as they were too: they may be read later.)
    if ahead && list.has_changed(title) == 0 {
        let (dst, at) = list.indirect_slot(bytes)?;
        let pass = pass_at((&dst, at), (src, offset), None, spec, how | BLOCK_REQUEST, tag)?;
        list.ahead_keep(
            Block { buffer, kind, how, base: offset, stride: step, records, title, dst: dst.clone(), dst_at: at },
            pass,
        );
        AHEAD[0].fetch_add(1, Relaxed);
        return Some((dst, at, false));
    }
    let budget = list.budget()?;
    let (dst, at) = list.indirect_slot(bytes)?;
    if !clamp_into_at(list, c, (&dst, at), budget, (src, offset), None, spec, how | BLOCK_REQUEST, tag) {
        return None;
    }
    list.clamp_block_keep(Block { buffer, kind, how, base: offset, stride: step, records, title, dst: dst.clone(), dst_at: at });
    BATCH[0].fetch_add(1, Relaxed);
    Some((dst, at, true))
}

/// geneva (overhead, diagnostics builds): whether a record executed as made by its count's bound
/// is checked by a dispatch of the clamp's program before it ([`record_check`]; on unless
/// `indirect_check=0`). The check writes nothing the title or the draws read (budget words
/// 7 to 9 alone): 152.7 checks a frame took 0.46 ms in one run, and each one rebinds the
/// list's compute pipeline and root signature.
#[cfg(feature = "diagnostics")]
pub(crate) fn check_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let on = larp_core::config::active().indirect_check.unwrap_or(true);
        if !on {
            tracing::info!("indirect: records executed as made by their count's bound not checked (indirect_check=0)");
        }
        on
    })
}

/// geneva (Intel port, 2026-12-10): the thread groups an indirect mesh dispatch of one record
/// without a count runs with when it is run as a direct dispatch instead
/// (`mesh_direct=<groups>`, 1 to 65,535; off when not set). The card hangs in its indirect
/// mesh path, about once every 2,000 frames (DRED: the list stopped at the execution or the mesh
/// work after it). The mesh program reads the title's record itself, unclamped, and groups at or
/// past its x end at once (`larp_shader::emit::SLOT_MESH_GROUPS`); groups the record asks past
/// this number do not run (the title's records asked at most 2,061 in the runs so far).
pub(crate) fn mesh_direct() -> Option<u32> {
    static ON: std::sync::OnceLock<Option<u32>> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let groups = larp_core::config::active().mesh_direct
            .filter(|n| (1..=65_535).contains(n));
        tracing::info!(groups, "indirect mesh dispatches run as direct ones of this many groups (mesh_direct; off when not set)");
        groups
    })
}

/// geneva (Intel port): the record a mesh program reads where no title record is bound
/// (`larp_shader::emit::SLOT_MESH_GROUPS`): x 0xFFFFFFFF, y and z 1, so every group of the
/// dispatch runs. An upload buffer kept for the process; asked again at the next draw when it
/// could not be made.
pub(crate) fn every_group() -> Option<u64> {
    use std::sync::atomic::{AtomicU64, Ordering};
    // (0: not made yet; two threads that both make one keep the first, the other is leaked)
    static AT: AtomicU64 = AtomicU64::new(0);
    let made = AT.load(Ordering::Acquire);
    if made != 0 {
        return Some(made);
    }
    let (buffer, data) = host()?.upload_buffer(crate::hostmem::Pool::Bind, 256)?;
    let words: [u32; 4] = [u32::MAX, 1, 1, 0];
    // SAFETY: a mapped upload buffer of 256 bytes.
    unsafe { std::ptr::copy_nonoverlapping(words.as_ptr().cast::<u8>(), data, size_of_val(&words)) };
    // SAFETY: a live buffer.
    let gpu = unsafe { buffer.GetGPUVirtualAddress() };
    // Kept for the process.
    std::mem::forget(buffer);
    Some(match AT.compare_exchange(0, gpu, Ordering::AcqRel, Ordering::Acquire) {
        Ok(_) => gpu,
        Err(first) => first,
    })
}

/// The non-destructive clamp of the `spec.2` records at `src` (kind, stride, records; with their
/// count buffer if they have one) into the list's scratch buffer ([`record_clamp_at`]): the
/// scratch buffer, and where in it the records are.
pub(crate) fn bound(
    list: &HostList,
    spec: (u32, u32, u32),
    src: (&ID3D12Resource, u64),
    count: Option<(&ID3D12Resource, u64)>,
) -> Option<(ID3D12Resource, u64)> {
    let bytes = validate_layout(spec, src.1, count.map(|(_, off)| off))?;
    let (c, budget) = (for_records(spec.2)?, list.budget()?);
    let (dst, at) = list.indirect_slot(bytes)?;
    clamp_into_at(list, c, (&dst, at), budget, src, count, spec, 0, 0).then_some((dst, at))
}
/// Bits of the clamp's `has_count`.
const IN_PARTS: u32 = 4;
/// (geneva, Intel port) One-dimensional by its program: the bound of [`one_d_groups`].
const ONE_DIM: u32 = 16;
/// The check of a record executed as made ([`record_check`]).
#[cfg(feature = "diagnostics")]
const CHECK: u32 = 8;

/// Why an indirect dispatch of a program with a group base is executed as
/// the title made it, not in parts ([`bounded`]): what keeps its record at
/// or below [`PART`] groups in x at every render size the layer gives (at
/// most 3840x2160: 240 x 136 tiles of 16 pixels), or that nothing read
/// says it can pass them.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Bound {
    /// The CPU writes the count and caps it: the batch cull's blocks
    /// (at most 17 and 1,024).
    Cpu = 0,
    /// The writer adds a fixed amount once per group of a dispatch of its
    /// own (the classified gathers, at most 9,180 at 2160p; the
    /// reconstruction, 1,170 at 1080p; the water simulation, 1,024).
    Writer = 1,
    /// The writer adds once per 16x16 tile of the screen (at most 32,640).
    Screen = 2,
    /// No bound is read for it, and nothing read says its record can pass
    /// the limit (it is not one of [`OVER`]); a diagnostics build checks
    /// every such record ([`record_check`]).
    Unread = 3,
}

/// The programs whose indirect dispatches are executed in parts
/// ([`bound_split`]): by their writer's arithmetic the record can pass
/// [`PART`] groups in x at a render size the layer gives.
/// By hash, in order.
const OVER: &[&str] = &[
    "0ea6fac38d096770", // DenoiseShadowMaskLDSPacked: by content
    "0f303afc7d91c03a", // TrailMapBlitBlurCombineFade: 65,536 for all of a map of 2,048 (`super::pipeline::TRAILS`)
    "1f1fbd86759b3da2", // ProjDecalReduceClassification_Scalarized: 129,600 at 2160p
    "2dc364df5d3278b8", // FinalGather_0_1_1_0: 115,200 at 1440p
    "34992f2b65a789a5", // TemporalResolve1_Alpha: 129,600 at 2160p
    "559d9f0184e15fe3", // TraceShadowRays_Checkerboard: by content
    "71883e40620a567a", // TemporalResolve2_Opaque_FrameStatistics: 129,600 at 2160p
    "940c2635dc1312f4", // FinalGather_1_1_1_0: 115,200 at 1440p
    "b96880482a17f632", // ProjDecalReduceClassification_Vectorized
    "c214b314ab910fcc", // TrailMapDepthBlurMasked: the same map's depth, 65,536 as well (`super::pipeline::TRAILS`)
    "c4183d3cbee28e8e", // ProjDecalResolve_Vectorized
    "cad2edef5ecea3ba", // Transmission: 129,600 at 2160p
    "e4a9f58e3acfcf7b", // ProjDecalResolve_Scalarized
];

/// The programs whose record's bound is read ([`Bound`]), by hash, in
/// order.
const BOUNDED: &[(&str, Bound)] = &[
    ("0184869d6e47e5fa", Bound::Writer), // Gather_Classified_8
    ("037ba4fa5aecbf89", Bound::Writer), // Gather_Classified_15
    ("06796b9a23b4a7b1", Bound::Writer), // GatherRaymarchedLocalLightsClassified13
    ("0a4eca09cad151c0", Bound::Writer), // Gather_Classified_31
    ("0d6e8ac93ccea91b", Bound::Writer), // GatherRaymarchedLocalLightsClassified6
    ("13f18b271bfdaca6", Bound::Writer), // GatherRaymarchedLocalLightsClassified28
    ("1ac5f63486c4698b", Bound::Writer), // GatherRaymarchedLocalLightsClassified30
    ("20ab5ea44cad8dca", Bound::Writer), // GatherRaymarchedLocalLightsClassified3
    ("26cf79a814c4a7c8", Bound::Writer), // Gather_Classified_25
    ("2854b7f2e22168ed", Bound::Screen), // NearPlaneTileClassificationSingleRender_UseEarlyOut
    ("2862e80ae0bfbd1f", Bound::Writer), // Gather_Classified_5
    ("2d1a812e23c2b70f", Bound::Writer), // GatherRaymarchedLocalLightsClassified11
    ("2dc1a06791036e46", Bound::Writer), // GatherRaymarchedLocalLightsClassified8
    ("374e035a642e7955", Bound::Screen), // NearPlaneTileClassificationSingleRender_BoundsCheck_UseEarlyOut
    ("38c735dff962d023", Bound::Writer), // Sweep
    ("3b471c122be79b3e", Bound::Cpu), // BatchCullMeshlets
    ("481d8caa494c661c", Bound::Writer), // Gather_Classified_22
    ("4a88a9732b2f30c4", Bound::Writer), // GatherRaymarchedLocalLightsClassified10
    ("4c97c2ac777ebc3c", Bound::Writer), // GatherRaymarchedLocalLightsClassified5
    ("4c9cd93d98b9347f", Bound::Writer), // GatherRaymarchedLocalLightsClassified15
    ("4fed4bf6248dbea2", Bound::Writer), // GatherRaymarchedLocalLightsClassified29
    ("542917a7b1af4dcd", Bound::Writer), // GatherRaymarchedLocalLightsClassified21
    ("5b919f378a79b1a1", Bound::Writer), // GatherRaymarchedLocalLightsClassified19
    ("5d31643ffcd84085", Bound::Writer), // Gather_Classified_27
    ("5d6ccbb896943e8f", Bound::Screen), // NearPlaneTileClassificationSingleRender
    ("5e197ce95da2d6ad", Bound::Writer), // GatherRaymarchedLocalLightsClassified22
    ("63381c3250b287fa", Bound::Screen), // SpatialFilter_Std
    ("6697dff15287e544", Bound::Writer), // GatherRaymarchedLocalLightsClassified16
    ("6f47c21364591991", Bound::Screen), // NearPlaneTileClassificationSingleRender_BoundsCheck
    ("7398df71d31fc190", Bound::Writer), // GatherRaymarchedLocalLightsClassified4
    ("756fa3f4e4b4e935", Bound::Writer), // Gather_Classified_29
    ("764ca63daec9c616", Bound::Cpu), // BatchCullMeshlets_ParaboloidShadows
    ("776d835da5ffa646", Bound::Writer), // Gather_Classified_18
    ("782e8e19cfa21ce1", Bound::Writer), // GatherRaymarchedLocalLightsClassified12
    ("7a071f906f98311b", Bound::Writer), // GatherRaymarchedLocalLightsClassified20
    ("7c1419b5888b6d38", Bound::Writer), // Gather_Classified_4
    ("7cd148448c6f5f5e", Bound::Screen), // ClearTileSingleRender
    ("84eafa50504bc9ef", Bound::Writer), // Gather_Classified_16
    ("85f8e9aba7fde2a6", Bound::Writer), // Gather_Classified_20
    ("87df99711607dd60", Bound::Writer), // Gather_Classified_19
    ("8a7b68076089f7a8", Bound::Writer), // Gather_Classified_17
    ("8bbcbda6008eaa37", Bound::Writer), // Gather_Classified_2
    ("8d0899ce5fcf72a7", Bound::Writer), // GatherRaymarchedLocalLightsClassified9
    ("90f66a7ce8cd6085", Bound::Writer), // Gather_Classified_7
    ("9146291b38ea9ce1", Bound::Cpu), // BatchCullInitArgs
    ("915ed81ea580a276", Bound::Writer), // Gather_Classified_3
    ("919bafe017d59512", Bound::Writer), // Gather_Classified_11
    ("95233550c259a69e", Bound::Writer), // GatherRaymarchedLocalLightsClassified31
    ("962a7cfc5520cf4f", Bound::Writer), // GatherRaymarchedLocalLightsClassified7
    ("982f3cccd5c04294", Bound::Writer), // ReconstructRaymarchClassifiedNoAlpha
    ("9c15f00bc28065f6", Bound::Writer), // GatherRaymarchedLocalLightsClassified0
    ("9c6637ef8c1f1d96", Bound::Writer), // Gather_Classified_13
    ("a76402b7158613cf", Bound::Writer), // Gather_Classified_23
    ("a9983f75e1e974a1", Bound::Writer), // GatherRaymarchedLocalLightsClassified14
    ("aa1b3f9d32f16240", Bound::Screen), // FillTileSingleRender
    ("ab8bd5a9904baf76", Bound::Writer), // GatherRaymarchedLocalLightsClassified2
    ("b3077d23eaff71b8", Bound::Writer), // Gather_Classified_14
    ("b461734931c923ed", Bound::Writer), // GatherRaymarchedLocalLightsClassified18
    ("b4939788e50c1ed7", Bound::Writer), // Gather_Classified_12
    ("b90ad53ea8b086b0", Bound::Writer), // GatherRaymarchedLocalLightsClassified26
    ("bba90b2f0ff2eada", Bound::Writer), // Gather_Classified_9
    ("bc6ca78d5425c179", Bound::Writer), // Gather_Classified_1
    ("c33149466b5352ed", Bound::Writer), // Gather_Classified_28
    ("c5c4a7e31b5aa399", Bound::Writer), // GatherRaymarchedLocalLightsClassified27
    ("c7feccae4e01e454", Bound::Writer), // Gather_Classified_0
    ("ce30cb330ef34306", Bound::Writer), // Gather_Classified_10
    ("d1934235b4c1a802", Bound::Writer), // GatherRaymarchedLocalLightsClassified17
    ("d6328cc01ebc6026", Bound::Screen), // FillTileSingleRender_BoundsCheck
    ("d650520811a54b13", Bound::Screen), // ClearTileSingleRender_BoundsCheck
    ("d9978c76c746d809", Bound::Writer), // ReconstructRaymarchClassifiedFull
    ("dafaedf3b3cf3c09", Bound::Writer), // GatherRaymarchedLocalLightsClassified1
    ("db18772fff8e2c62", Bound::Writer), // Gather_Classified_21
    ("dd1a1a8167ae636e", Bound::Writer), // Gather_Classified_24
    ("df3aef23e6df0b24", Bound::Writer), // Gather_Classified_6
    ("e1efefa86dc88889", Bound::Writer), // ComputeTimestep
    ("e5008781a83e9e6d", Bound::Writer), // Gather_Classified_26
    ("e510f34f4e2abadb", Bound::Writer), // GatherRaymarchedLocalLightsClassified23
    ("e71c92f2a86c8760", Bound::Writer), // GatherRaymarchedLocalLightsClassified24
    ("e8dae012dd07a9ba", Bound::Cpu), // BatchCullMeshlets_ParaboloidShadows_Prev
    ("ede59e0c382bd4d9", Bound::Writer), // Gather_Classified_30
    ("fb251bdc3c450bd3", Bound::Writer), // GatherRaymarchedLocalLightsClassified25
    ("fc5e66f8f873d3bb", Bound::Cpu), // BatchCullMeshlets_Prev
    ("ff6fdf23ce0b9048", Bound::Screen), // SpatialFilter
];

/// Whether an indirect dispatch of program `hash` is executed as the title
/// made it, and why: every program but those of [`OVER`].
pub(crate) fn bounded(hash: &str) -> Option<Bound> {
    if OVER.binary_search(&hash).is_ok() {
        return None;
    }
    Some(BOUNDED.binary_search_by(|(h, _)| (*h).cmp(hash)).map_or(Bound::Unread, |i| BOUNDED[i].1))
}
