/// Reads a `T` of title memory.
fn read<T: Copy + Default>(at: u64) -> Option<T> {
    if at == 0 {
        return None;
    }
    let mut v = T::default();
    // SAFETY: `v` is plain data of that many bytes.
    let bytes = unsafe { std::slice::from_raw_parts_mut((&raw mut v).cast::<u8>(), size_of::<T>()) };
    crate::host::read_into(at as *const u8, bytes).then_some(v)
}

/// One structure of a call, as the host builds it.
struct Job {
    dest: u64,
    top: bool,
    flags: u32,
    count: u32,
    /// Bottom level: the geometry descriptions (host addresses).
    geometries: Vec<D3D12_RAYTRACING_GEOMETRY_DESC>,
    /// Bottom level: packed index buffers to decode (geometry, source, triangles, corner swap).
    decodes: Vec<(usize, (u64, u64), u32, bool)>,
    /// Bottom level: quantised positions (vertex format 16) to decode (geometry, source of the
    /// header and vertices, vertices, stride).
    positions: Vec<(usize, (u64, u64), u32, u32)>,
    /// Bottom level: each geometry's 3x4 transform (geometry, title address, its 48 bytes as
    /// read at the call), put in the list's upload memory where the build reads it
    /// ([`place_transforms`]). The title writes a transform only where it makes the record
    /// that holds it (`rt_MakeBvhRecord_Prebuild`, `rt_make_blob_bvh_record`,
    /// `rt_bvh_record_copy`), before it hands the record to the call, in memory of the
    /// coherent heap no object holds; nothing on the GPU but the builder reads it.
    transforms: Vec<(usize, u64, [u32; 12])>,
    /// Top level: the title's instance array (host address, its bias from 16 bytes).
    instances: Option<(u64, u32)>,
    /// Top level: its instance array's range ([`instance_array`]).
    array: Option<Arc<Range>>,
    /// The host's sizes of the structure, built in full ([`size_job`]).
    info: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_PREBUILD_INFO,
    /// A build's: the [`Block`] its destination lies in ([`placed`]). `None` for a rehydrate's
    /// (a prebuilt structure, in a [`Slab`]).
    block: Option<ID3D12Resource>,
    /// A build's in a reserved block: the span of its destination's bytes, and the bytes it was
    /// taken for ([`placed`]).
    span: Option<(Arc<Span>, u64)>,
    /// A build's: its range of the title's scratch buffer, the host address and the bytes
    /// ([`title_scratch`]). `None` for a rehydrate's: the title gives a rehydrate no scratch,
    /// and the layer's own is used.
    scratch: Option<(u64, u64)>,
    /// Where the title asks for the structure's compacted size (its post-build
    /// descriptions' destinations).
    posts: Vec<u64>,
    /// Top level: the title's instance descriptions as read at the call, for the report.
    #[cfg(feature = "diagnostics")]
    described: Vec<[u32; 16]>,
    /// Bottom level: where each geometry's triangles are in title memory, for the report.
    #[cfg(feature = "diagnostics")]
    sources: Vec<Source>,
}

/// In place of the DLL's `BuildRaytracingAccelerationStructureBatched2X(list, count, descs)`:
/// the title's asks for compacted sizes (the descriptions' post-build information) are
/// answered from the host structures.
///
/// Each structure is built at its destination, in the block of the title's structure memory
/// it lies in, when its host size fits the range the title gave it ([`placed`], decided here,
/// where no lock of the layer is held: the arena's entries take a lock of the title's), with
/// the scratch the title gave it ([`title_scratch`]).
pub(crate) fn built(list: usize, count: u32, descs: *const u8) {
    let Some(ready) = ready() else { return };
    C[C_CALL_BUILDS].fetch_add(1, Ordering::Relaxed);
    let count = u64::from(count.min(4096));
    // Every description's scratch address (+0x28): each build's range ends where the next of
    // the call begins.
    let scratches: Vec<u64> = (0..count).map(|i| read::<u64>(descs as u64 + i * 80 + 0x28).unwrap_or(0)).collect();
    let mut jobs = Vec::new();
    for i in 0..count {
        let d = descs as u64 + i * 80;
        let Some(dest) = read::<u64>(d).filter(|&a| a != 0) else { continue };
        let posts = post_asks(d);
        if let Some(mut job) = job(dest, d + 8) {
            job.posts = posts;
            size_job(ready, &mut job);
            // An update writes where its source stands and needs the source's bytes (D3D12: "the
            // memory requirement for the output acceleration structure is the same as in the
            // input"), not a full build's: the title updates a compacted structure in the range
            // it allocated at the compacted size. An update with no structure to update is made
            // a full build ([`record_jobs`]) and needs a full build's.
            let standing = (job.flags & 0x20 != 0)
                .then(|| map().as_ref().and_then(|m| m.get(&dest)).filter(|s| s.top == job.top && s.updatable).map(|s| s.size))
                .flatten();
            let (need, what) = match standing {
                Some(size) => (size, "an update"),
                None if job.flags & 0x20 != 0 => (job.info.ResultDataMaxSizeInBytes, "an update with no structure, a full build"),
                None => (job.info.ResultDataMaxSizeInBytes, "a build"),
            };
            let Some((block, span)) = placed(dest, need, what) else { continue };
            let Some(scratch) = title_scratch(dest, scratches[i as usize], &scratches) else { continue };
            job.block = Some(block);
            job.span = span.map(|s| (s, need));
            job.scratch = Some(scratch);
            jobs.push(job);
        }
    }
    record(list, jobs, false);
}

/// The scratch the title gave the build of the structure at `dest`: its address `at` in the
/// title's scratch buffer (`rt_BuildBvhBatch_dup` hands each build of a batch the next range
/// of it, on 256 bytes, of the size its prebuild returned, the host's), as the host address
/// of the buffer's copy, and the bytes to the next build's range in the same call (`all`, the
/// call's scratch addresses) or to the buffer's end. The title's buffer is memory the card
/// owns (`gbuf_new_rw_transient`: the alias pool or the write-combined heap), whose copy is a
/// buffer in the card's memory with unordered access that nothing copies in or out
/// (`crate::shadow`, `owned_copy`), kept by the list it is used on; between batches that
/// reuse the buffer the title puts an unordered access barrier, as on the console. Refused,
/// counted (the record at `dest` ends), when the description names no scratch, the address
/// is in no memory the card owns, or its host address is not on 256 bytes.
fn title_scratch(dest: u64, at: u64, all: &[u64]) -> Option<(u64, u64)> {
    let refuse = |why: usize| {
        C[why].fetch_add(1, Ordering::Relaxed);
        map().as_mut().and_then(|m| gone(m, dest));
        None
    };
    if at == 0 {
        return refuse(C_SCRATCH_NONE);
    }
    let Some(copy) = crate::shadow::find(at, 1).filter(|c| c.owned()) else {
        static SAID: std::sync::Once = std::sync::Once::new();
        SAID.call_once(|| {
            tracing::warn!(
                at = format_args!("{at:#x}"),
                "host ray tracing: a build's scratch is not in memory the card owns; refused"
            );
        });
        return refuse(C_SCRATCH_NOT_OWNED);
    };
    let left = copy.left(at);
    let range = all.iter().filter(|&&s| s > at).min().map_or(left, |&next| (next - at).min(left));
    let gpu = copy.gpu(at);
    // D3D12 wants a build's scratch on 256 bytes; the title's are (its cursor steps by 256 from
    // its buffer's start), so the host's are when the copy begins where the title's buffer does.
    if !gpu.is_multiple_of(256) {
        return refuse(C_SCRATCH_UNALIGNED);
    }
    COPIES.with(|c| c.borrow_mut().push((copy, at, range)));
    Some((gpu, range))
}

/// The compacted-size asks of the 80-byte build description at `d`: its post-build
/// descriptions (count at +0x30, pointer at +0x38; each D3D12's 16 bytes, the destination
/// then the info type). Asks of another type are counted and not answered (the first of each
/// type said once).
fn post_asks(d: u64) -> Vec<u64> {
    let (Some(n), Some(at)) = (read::<u32>(d + 0x30), read::<u64>(d + 0x38)) else { return Vec::new() };
    let mut asks = Vec::new();
    for p in 0..u64::from(n.min(16)) {
        let (Some(dest), Some(kind)) = (read::<u64>(at + p * 16), read::<u32>(at + p * 16 + 8)) else { continue };
        if dest == 0 {
            continue;
        }
        if kind == D3D12_RAYTRACING_ACCELERATION_STRUCTURE_POSTBUILD_INFO_COMPACTED_SIZE.0 as u32 {
            C[C_POST_ASKED].fetch_add(1, Ordering::Relaxed);
            asks.push(dest);
            continue;
        }
        C[C_POST_OTHER_TYPE].fetch_add(1, Ordering::Relaxed);
        static SAID: Mutex<Vec<u32>> = Mutex::new(Vec::new());
        let mut said = SAID.lock().unwrap_or_else(|e| e.into_inner());
        if !said.contains(&kind) {
            said.push(kind);
            tracing::warn!(
                kind,
                dest = format_args!("{dest:#x}"),
                "host ray tracing: the title asks for post-build information of a type other \
                 than the compacted size; not answered"
            );
        }
    }
    asks
}

/// In place of the DLL's `RehydrateRaytracingAccelerationStructureBatched2X(list, count, descs,
/// cpu)`: full builds from the descriptions' inputs. Diagnostics builds also count the opaque
/// bits of the dehydrated leaves against the geometries' flags ([`leaf_flags`]).
pub(crate) fn rehydrated(list: usize, count: u32, descs: *const u8, cpu: *const u64) {
    let Some(ready) = ready() else { return };
    C[C_CALL_REHYDRATES].fetch_add(1, Ordering::Relaxed);
    #[cfg(not(feature = "diagnostics"))]
    let _ = cpu;
    let mut jobs = Vec::new();
    // (the description's index, its address, its destination)
    let dests: Vec<(u64, u64, u64)> = (0..u64::from(count.min(4096)))
        .filter_map(|i| {
            let d = descs as u64 + i * 48;
            read::<u64>(d).filter(|&a| a != 0).map(|dest| (i, d, dest))
        })
        .collect();
    // A rehydrate where a structure stands: the title rehydrates a blob again while its
    // resource is loaded (or names one where its memory was not seen taken back).
    let over = map().as_ref().map_or(0, |m| dests.iter().filter(|e| m.contains_key(&e.2)).count());
    C[C_REHYDRATE_OVER].fetch_add(over as u64, Ordering::Relaxed);
    for (i, d, dest) in dests {
        #[cfg(not(feature = "diagnostics"))]
        let _ = i;
        if let Some(mut job) = job(dest, d + 8) {
            job.flags &= !0x20;
            size_job(ready, &mut job);
            #[cfg(feature = "diagnostics")]
            leaf_flags(&job, d, cpu as u64, i);
            jobs.push(job);
        }
    }
    record(list, jobs, true);
}

/// In place of the DLL's `CopyRaytracingAccelerationStructure(list, dest, source, mode)`: a
/// copy in the compacting mode (D3D12's, 1) of a source built with `ALLOW_COMPACTION` whose
/// compacted size the card has written compacts the host structure to that size; any other
/// copy is a clone, counted by why. The copy is made at its destination, in its block, when
/// its size fits the range the title gave it ([`placed`]).
pub(crate) fn copied(list: usize, dest: u64, source: u64, mode: u32) {
    let Some(ready) = ready() else { return };
    const COMPACT: u32 = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_COPY_MODE_COMPACT.0 as u32;
    C[C_CALL_COPIES].fetch_add(1, Ordering::Relaxed);
    if mode != COMPACT && mode != D3D12_RAYTRACING_ACCELERATION_STRUCTURE_COPY_MODE_CLONE.0 as u32 {
        C[C_COPY_OTHER_MODE].fetch_add(1, Ordering::Relaxed);
        static SAID: Mutex<Vec<u32>> = Mutex::new(Vec::new());
        let mut said = SAID.lock().unwrap_or_else(|e| e.into_inner());
        if !said.contains(&mode) {
            said.push(mode);
            tracing::warn!(
                mode,
                "host ray tracing: a structure copy of a mode other than clone and compact; made as a clone"
            );
        }
    }
    // The compacted size when this copy compacts, read once (the card writes it), and the
    // bytes the copy needs: the map is not held over the title's arena entries ([`placed`]).
    let sized = map().as_ref().and_then(|m| m.get(&source)).map(|from| {
        let compact = (mode == COMPACT)
            .then(|| {
                if !from.compactable {
                    C[C_COMPACT_UNFLAGGED].fetch_add(1, Ordering::Relaxed);
                    return None;
                }
                let n = from.compacted_size();
                if n.is_none() {
                    C[C_COMPACT_UNREAD].fetch_add(1, Ordering::Relaxed);
                }
                n
            })
            .flatten();
        (compact, compact.unwrap_or(from.size))
    });
    let Some((compact, size)) = sized else {
        C[C_COPY_WITHOUT].fetch_add(1, Ordering::Relaxed);
        map().as_mut().and_then(|m| gone(m, dest));
        return;
    };
    // At the destination, in its block, when it fits the range the title gave it.
    let Some((block, span)) = placed(dest, size, if compact.is_some() { "a compaction copy" } else { "a copy" }) else {
        return;
    };
    let done = crate::list::with_recording(list as crate::object::This, |l, state| {
        let mut m = map();
        let m = m.get_or_insert_with(BTreeMap::new);
        let Some(from) = m.get(&source) else {
            C[C_COPY_WITHOUT].fetch_add(1, Ordering::Relaxed);
            gone(m, dest);
            return;
        };
        let (from_gpu, top, holds) = (from.gpu, from.top, from.holds.clone());
        // A compacted structure takes updates as its source did (D3D12 keeps in it what an
        // update needs while ALLOW_UPDATE is set, and an update's output needs its input's
        // bytes: the title updates it in place, in the range of the compacted size) and is not
        // compacted again; a clone keeps the source's flags and compacted size.
        let (updatable, compactable, compacted, updated) = match compact {
            Some(_) => (from.updatable, false, None, None),
            None => (from.updatable, from.compactable, from.compacted.clone(), from.updated.clone()),
        };
        if let Some(n) = compact {
            C[C_COMPACTED].fetch_add(1, Ordering::Relaxed);
            C[C_COMPACTED_FROM].fetch_add(from.size, Ordering::Relaxed);
            C[C_COMPACTED_TO].fetch_add(n, Ordering::Relaxed);
        }
        let (from_resource, from_span) = (from.resource.clone(), from.span.clone());
        let (from_range, ranges) = (from.range.clone(), from.ranges.clone());
        let Ok(l4) = l.list().cast::<ID3D12GraphicsCommandList4>() else {
            gone(m, dest);
            return;
        };
        let (resource, gpu) = (block, dest);
        // The copy's positions: the destination's own range again where it holds them, else a
        // new one.
        let fits = |s: &Structure| s.range.as_ref().zip(from_range.as_ref()).is_some_and(|(d, f)| d.len >= f.len);
        let range = from_range.as_ref().and_then(|f| {
            let own = m.get(&dest).filter(|s| s.top == top && fits(s)).and_then(|s| s.range.clone());
            own.or_else(|| allocate(f.len, f.triangles, f.array))
        });
        if top && from_range.is_some() && range.is_none() {
            // No room for the instance array: no host structure.
            gone(m, dest);
            return;
        }
        let how = if compact.is_some() {
            D3D12_RAYTRACING_ACCELERATION_STRUCTURE_COPY_MODE_COMPACT
        } else {
            D3D12_RAYTRACING_ACCELERATION_STRUCTURE_COPY_MODE_CLONE
        };
        // SAFETY: an open list; both structures live while the list holds them.
        unsafe {
            l4.ResourceBarrier(&[uav_barrier()]);
            l4.CopyRaytracingAccelerationStructure(gpu, from_gpu, how);
        }
        if let (Some(f), Some(r)) = (&from_range, &range) {
            let copies = &ready.copies;
            copies.copy.bind(l);
            let quads = (f.len / 16) as u32;
            let groups = quads.div_ceil(64).clamp(1, MOST_GROUPS);
            // SAFETY: an open list; the pool lives as long as the process, both ranges while
            // the list holds them.
            unsafe {
                let constants = [f.at as u32, r.at as u32, quads, groups * 64];
                l.list().SetComputeRoot32BitConstants(0, 4, constants.as_ptr().cast(), 0);
                l.list().SetComputeRootUnorderedAccessView(1, copies.gpu);
                l.list().Dispatch(groups, 1, 1);
            }
            l.hold(Box::new([f.clone(), r.clone()]));
            state.host_compute_lost();
            POS[X_COPIED].fetch_add(1, Ordering::Relaxed);
        }
        // SAFETY: an open list.
        unsafe { l4.ResourceBarrier(&[uav_barrier()]) };
        l.keep(&from_resource);
        l.keep(&resource);
        keep_span(l, &from_span);
        keep_span(l, &span);
        put(
            m,
            dest,
            Structure {
                resource,
                gpu,
                size,
                lease: None,
                span,
                top,
                updatable,
                holds,
                range,
                ranges,
                compactable,
                compacted,
                updated,
            },
        );
        C[C_COPIES].fetch_add(1, Ordering::Relaxed);
        #[cfg(feature = "diagnostics")]
        if top {
            with(&TOPS, |m| {
                if let Some(d) = m.get(&source).cloned() {
                    m.insert(dest, d);
                }
            });
        } else {
            with(&MADE, |m| {
                let geometries = m.get(&source).map(|f| f.geometries.clone()).unwrap_or_default();
                m.insert(dest, Made { how: format!("copied from {source:#x}"), geometries });
            });
        }
    });
    if done.is_none() {
        C[C_NO_LIST].fetch_add(1, Ordering::Relaxed);
    }
}
