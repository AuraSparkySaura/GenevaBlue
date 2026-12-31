/// Diagnostics: in `list`, before the execution of the record at `src` of a
/// program [`bounded`] exempts, one group of the clamp's pipeline that reads
/// the record and notes in the list's budget words whether a dimension
/// passes [`PART`] (word 7) and the largest x (word 8). It writes no record
/// and charges no budget: no barrier after it. The title's barrier that
/// orders the clamp's read of a record (`crate::barriers` `Read::widen`)
/// orders it. Replaces the list's compute root signature and pipeline
/// (callers bind theirs after). False, with nothing recorded, if the
/// record or the clamp is not there.
#[cfg(feature = "diagnostics")]
pub(crate) fn record_check(list: &HostList, (src, src_offset): (&ID3D12Resource, u64), tag: u32) -> bool {
    let Some(bytes) = validate_layout((2, 12, 1), src_offset, None) else { return false };
    let (Some(c), Some(budget)) = (clamp(), list.budget()) else { return false };
    // SAFETY: a live D3D12 buffer resource.
    let base = unsafe { src.GetGPUVirtualAddress() };
    let (src_gpu, args_offset) = match src_offset.checked_add(bytes).filter(|&end| end <= u64::from(u32::MAX)) {
        Some(_) => (base, src_offset as u32),
        None => (base + src_offset, 0),
    };
    if !src_gpu.is_multiple_of(4) || !budget.is_multiple_of(4) {
        return false;
    }
    list.note_op(|| "check (ours, the group counts of a record executed as made by its count's bound)".to_owned());
    let constants = [2u32, 12, 1, args_offset, CHECK, tag];
    // SAFETY: an open list; our root signature and pipeline; the record's
    // buffer and the list's budget words, live. Nothing is written but the
    // budget's words 7 and 8, by atomics.
    unsafe {
        let l = list.list();
        l.SetComputeRootSignature(&c.root);
        l.SetPipelineState(&c.pso);
        l.SetComputeRootUnorderedAccessView(4, budget);
        l.SetComputeRoot32BitConstants(0, 6, constants.as_ptr().cast(), 0);
        l.SetComputeRootShaderResourceView(1, src_gpu);
        l.SetComputeRootShaderResourceView(2, src_gpu);
        // Not written in the check mode.
        l.SetComputeRootUnorderedAccessView(3, budget);
        l.Dispatch(1, 1, 1);
    }
    crate::cardzones::validated(list, 1);
    true
}

/// Diagnostics, from the budget words of a list's last run (word 7: exempt
/// records that asked more than [`PART`] groups in a dimension; word 8: the
/// largest x one asked; word 9: the tag of a program one of them was of,
/// its hash's first eight digits), since the last report.
#[cfg(feature = "diagnostics")]
pub(crate) static EXEMPT_ASKED: [std::sync::atomic::AtomicU64; 3] =
    [const { std::sync::atomic::AtomicU64::new(0) }; 3];

/// The clamp into `list`'s scratch buffer `dst` from `at` bytes on, a place
/// no earlier clamp of the recording wrote (`HostList::indirect_slot`):
/// the scratch stays common, nothing orders the clamp's write after earlier
/// work (the title's barrier, widened, orders the record it reads), and one
/// global barrier orders it before the fetch.
#[allow(clippy::too_many_arguments)]
fn clamp_into_at(
    list: &HostList,
    c: &Clamp,
    (dst, at): (&ID3D12Resource, u64),
    budget: u64,
    src: (&ID3D12Resource, u64),
    count: Option<(&ID3D12Resource, u64)>,
    spec: (u32, u32, u32),
    how: u32,
    tag: u32,
) -> bool {
    crate::cardzones::mark_clamp(list);
    let recorded = record_clamp_at(c, list.list(), (dst, at), budget, src, count, spec, how, tag);
    if recorded {
        crate::cardzones::validated(list, 1);
        crate::barriers::wait(list, crate::barriers::Wait::ClampAfter);
    }
    recorded
}

/// Records the clamp, the records written from `dst_at` bytes into `dst`,
/// with no barrier and no transition ([`record_passes`]). `how`:
/// [`IN_PARTS`], one dispatch in parts ([`bound_split`]); 0, not. False,
/// with nothing recorded, if the layout or the addresses do not fit the
/// clamp.
#[allow(clippy::too_many_arguments)]
fn record_clamp_at(
    c: &Clamp,
    l: &ID3D12GraphicsCommandList,
    (dst, dst_at): (&ID3D12Resource, u64),
    budget: u64,
    (src, src_offset): (&ID3D12Resource, u64),
    count: Option<(&ID3D12Resource, u64)>,
    (kind, stride, records): (u32, u32, u32),
    how: u32,
    // (geneva, Intel port) Without a count buffer: the program's tag, in the count's offset.
    tag: u32,
) -> bool {
    if !budget.is_multiple_of(4) {
        return false;
    }
    let Some(pass) = pass_at((dst, dst_at), (src, src_offset), count, (kind, stride, records), how, tag) else {
        return false;
    };
    record_passes(c, l, budget, &[pass]);
    true
}

/// The pass [`record_clamp_at`] records; `None` if the layout or the addresses do not fit the
/// clamp.
fn pass_at(
    (dst, dst_at): (&ID3D12Resource, u64),
    (src, src_offset): (&ID3D12Resource, u64),
    count: Option<(&ID3D12Resource, u64)>,
    (kind, stride, records): (u32, u32, u32),
    how: u32,
    tag: u32,
) -> Option<Pass> {
    let bytes = validate_layout((kind, stride, records), src_offset, count.map(|(_, off)| off))?;
    // SAFETY: live D3D12 buffer resources.
    let (src_base, dst_gpu) = unsafe { (src.GetGPUVirtualAddress(), dst.GetGPUVirtualAddress() + dst_at) };
    if !src_base.is_multiple_of(4) || !dst_gpu.is_multiple_of(4) {
        return None;
    }
    let (src_gpu, args_offset) = match src_offset
        .checked_add(bytes)
        .filter(|&end| end <= u64::from(u32::MAX))
    {
        Some(_) => (src_base, src_offset as u32),
        None => {
            let rebased = src_base.checked_add(src_offset)?;
            (rebased, 0)
        }
    };
    let (count_gpu, has_count, count_offset) = match count {
        Some((buf, off)) => {
            // SAFETY: a live D3D12 buffer resource.
            let base = unsafe { buf.GetGPUVirtualAddress() };
            if !base.is_multiple_of(4) {
                return None;
            }
            match off.checked_add(4).filter(|&end| end <= u64::from(u32::MAX)) {
                Some(_) => (base, 1u32, off as u32),
                None => {
                    let rebased = base.checked_add(off)?;
                    (rebased, 1u32, 0u32)
                }
            }
        }
        None => (src_gpu, 0u32, tag),
    };
    let constants = [kind, stride, records, args_offset, has_count | how, count_offset];
    Some((src_gpu, count_gpu, dst_gpu, constants, records))
}

/// geneva (overhead, 2026-12-12): `clamp_ahead=1` (off when not set, and without
/// [`batch_kinds`]): blocks of records clamped ahead of the list that executes them, not inside
/// it. As long as no command recorded into a host list may have written memory
/// (`HostList::stored`: a program that stores to buffers, a copy, a query's or a value's write),
/// a record holds at its execution what it held when the list began, whichever earlier list
/// wrote it (told by the ranges a command may write where they are known,
/// `HostList::stored_in`); its clamp then goes to a small list of the list's own that runs just before it
/// ([`record_ahead`]): one wait before all of them and one behind, and none between the list's
/// draws. (Our own test: a clamp and its wait between two small draws cost the Arc
/// 140T 7 us, a draw 0.1. One run in play: 1,600 a frame, 870 to 1,080 of them between two
/// draws of one target set.)
pub(crate) fn ahead_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let on = batching() && larp_core::config::active().clamp_ahead.unwrap_or(false);
        if larp_core::config::active().clamp_ahead.is_some() {
            tracing::info!(on, "indirect records clamped ahead of the list that executes them while nothing in it may have written them (clamp_ahead; off when not set; needs clamp_batch)");
        }
        on
    })
}

/// Blocks clamped ahead, executions that read one, and executions of a batched kind whose list
/// may have written memory before them, since the last report.
pub(crate) static AHEAD: [std::sync::atomic::AtomicU64; 3] = [const { std::sync::atomic::AtomicU64::new(0) }; 3];

/// Why a list's records are not clamped ahead of it: what one of its commands may have written.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub(crate) enum Stored {
    /// Anything: a program that stores through an address.
    Address = 1,
    /// Anything: a program that stores, and picks views from the heap by an index.
    Picked = 2,
    /// Anything: a view a program may store through is not known.
    Unknown = 3,
    /// Anything: a copy or a resolve into a place not known.
    Copy = 4,
    /// Anything: what the layer records itself in the middle of a list.
    Layer = 5,
    /// More ranges than are kept ([`add_range`]).
    Many = 6,
    /// The record itself, or one of its block.
    Range = 7,
}

/// Executions not read from a block clamped ahead, by [`Stored`], since the last report.
pub(crate) static REFUSED: [std::sync::atomic::AtomicU64; 8] = [const { std::sync::atomic::AtomicU64::new(0) }; 8];

/// Adds `from..to` to `ranges`, joined with one it meets or touches; false, with nothing added, if
/// that would make more than `most` of them.
pub(crate) fn add_range(ranges: &mut Vec<(u64, u64)>, (from, to): (u64, u64), most: usize) -> bool {
    if let Some(r) = ranges.iter_mut().find(|r| r.0 <= to && from <= r.1) {
        *r = (r.0.min(from), r.1.max(to));
        return true;
    }
    if ranges.len() >= most {
        return false;
    }
    ranges.push((from, to));
    true
}

#[test]
fn ranges_written_are_joined_and_never_lose_a_byte() {
    let mut r = Vec::new();
    for range in [(100, 200), (300, 400), (200, 250), (120, 130), (240, 310)] {
        assert!(add_range(&mut r, range, 2));
        assert!(r.iter().any(|&(a, b)| a <= range.0 && range.1 <= b), "{range:?} is covered");
    }
    assert_eq!(r, [(100, 310), (300, 400)]);
    assert!(!add_range(&mut r, (500, 600), 2), "no room: the caller takes everything as written");
    assert_eq!(r.len(), 2);
    assert!(add_range(&mut r, (390, 600), 2), "joining takes no room");
}

/// Records the clamps `passes` into `list`, a list of the layer's that runs just before the one
/// that executes their records; `budget`: 64 bytes of card memory of their own, zeroed here. And the
/// dispatches that make the `triangles` of its mesh draws (`crate::plain`), behind the same wait.
pub(crate) fn record_ahead(
    list: &ID3D12GraphicsCommandList,
    passes: &[Pass],
    budget: u64,
    triangles: &crate::plain::Passes,
) -> windows::core::Result<()> {
    use windows::core::Interface;
    if passes.is_empty() {
        crate::barriers::buffers_on(list)?;
        triangles.record(list);
        return crate::barriers::made_ahead(list, false, true);
    }
    let Some(c) = batch_clamp() else {
        return Err(windows::core::Error::empty());
    };
    let list2 = list.cast::<ID3D12GraphicsCommandList2>()?;
    let zeros: [D3D12_WRITEBUFFERIMMEDIATE_PARAMETER; 16] =
        std::array::from_fn(|k| D3D12_WRITEBUFFERIMMEDIATE_PARAMETER { Dest: budget + 4 * k as u64, Value: 0 });
    // SAFETY: an open list; 64 bytes of a live buffer of the layer's.
    unsafe { list2.WriteBufferImmediate(zeros.len() as u32, zeros.as_ptr(), None) };
    // Behind everything sent before (what wrote the records), and the zeros.
    crate::barriers::buffers_on(list)?;
    record_passes(c, list, budget, passes);
    triangles.record(list);
    crate::barriers::made_ahead(list, true, !triangles.is_empty())
}

/// One pass of the clamp: the source, count (or table) and destination
/// GPU addresses, its constants, and its records.
pub(crate) type Pass = (u64, u64, u64, [u32; 6], u32);

/// Records `passes` into `l`, the passes alone (the caller orders them,
/// [`clamp_into_at`]).
fn record_passes(c: &Clamp, l: &ID3D12GraphicsCommandList, budget: u64, passes: &[Pass]) {
    // Diagnostics: counted.
    #[cfg(feature = "diagnostics")]
    crate::copystat::add(crate::copystat::C::IndirectBounded, 1);
    // SAFETY: an open list; our root signature and pipeline; live source,
    // count, scratch destination, and budget buffers. `src` and `count` stay
    // in `COMMON` / `GENERIC_READ` via implicit buffer promotion, and the
    // scratch destination stays `COMMON`, as the host copies do.
    unsafe {
        let mut bound = false;
        for &(src_gpu, count_gpu, dst_gpu, constants, records) in passes {
            if records == 0 {
                continue;
            }
            if !bound {
                l.SetComputeRootSignature(&c.root);
                l.SetPipelineState(&c.pso);
                l.SetComputeRootUnorderedAccessView(4, budget);
                bound = true;
            }
            l.SetComputeRoot32BitConstants(0, 6, constants.as_ptr().cast(), 0);
            l.SetComputeRootShaderResourceView(1, src_gpu);
            l.SetComputeRootShaderResourceView(2, count_gpu);
            l.SetComputeRootUnorderedAccessView(3, dst_gpu);
            l.Dispatch(records.div_ceil(64), 1, 1);
        }
    }
}
