fn with_alloc<R>(f: impl FnOnce(&mut Alloc) -> R) -> R {
    let mut a = lock(&ALLOC);
    f(a.get_or_insert_with(Alloc::default))
}

/// The caps, the inputs copied and the toggle's chunk are a frame's; a
/// thread still recording for the frame before (lists straddle a present)
/// counts into the newer one.
fn frame_turn(a: &mut Alloc, frame: u64) {
    if frame <= a.frame {
        return;
    }
    a.frame = frame;
    a.copies = 0;
    a.consts = 0;
    a.inputs.clear();
    a.dropped_now = false;
    seal(a);
}

fn seal(a: &mut Alloc) {
    if let Some(c) = a.current.take() {
        a.chunks[c].sealed = Some(crate::queue::presented());
    }
}

fn buffer(kind: D3D12_HEAP_TYPE, size: u64, state: D3D12_RESOURCE_STATES) -> Option<ID3D12Resource> {
    let host = crate::host::host()?;
    let heap = D3D12_HEAP_PROPERTIES { Type: kind, ..Default::default() };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: size,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        ..Default::default()
    };
    let mut made: Option<ID3D12Resource> = None;
    // SAFETY: plain creation.
    unsafe { host.device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, state, None, &mut made) }.ok()?;
    made.inspect(|b| crate::hostmem::committed(crate::hostmem::Pool::Diagnostics, &heap, b))
}

/// Room for `len` bytes of a copy recorded at `record_frame`: the
/// buffer and the byte the copy goes to, and where that is.
fn alloc(
    a: &mut Alloc,
    len: u64,
    record_frame: u64,
    tail: String,
    head: Option<[u32; 5]>,
) -> Result<(ID3D12Resource, u64, Dest), &'static str> {
    let c = config().ok_or("off")?;
    if a.frozen {
        return Err("the ring was being saved");
    }
    if TOGGLE.load(Relaxed) {
        if a.dropped_now {
            return Err("the frame's copies were dropped");
        }
        if len > c.chunk {
            return Err("larger than a chunk of the pool");
        }
        let waiting: u64 = a.chunks.iter().filter(|ch| ch.busy && ch.sealed.is_some()).map(|ch| ch.used).sum();
        let fits = a.current.is_some_and(|i| a.chunks[i].used.next_multiple_of(ALIGN) + len <= c.chunk);
        let behind = waiting + QUEUED.load(Relaxed) > c.backlog;
        if !fits {
            seal(a);
            let free = if behind { None } else { a.chunks.iter().position(|ch| !ch.busy) };
            match free {
                Some(i) => {
                    a.chunks[i].busy = true;
                    a.chunks[i].used = 0;
                    a.current = Some(i);
                }
                None => {
                    drop_frame(a, record_frame);
                    return Err(if behind { "the writer was behind" } else { "the pool was empty" });
                }
            }
        } else if behind {
            drop_frame(a, record_frame);
            return Err("the writer was behind");
        }
        let i = a.current.ok_or("no chunk")?;
        let ch = &mut a.chunks[i];
        let offset = ch.used.next_multiple_of(ALIGN);
        ch.used = offset + len;
        ch.entries.push(Entry { offset, len, record_frame, tail, head, ordinal: None, path: None, dropped: false });
        return Ok((ch.buffer.clone(), offset, Dest::Pool { chunk: i, offset }));
    }
    if a.ring.is_none() && !a.ring_failed {
        a.ring = buffer(D3D12_HEAP_TYPE_DEFAULT, c.ring, D3D12_RESOURCE_STATE_COMMON).map(|buffer| Ring { buffer, cap: c.ring, head: 0 });
        a.ring_failed = a.ring.is_none();
        if a.ring_failed {
            tracing::warn!("pass recorder: no ring of {} MiB on the card; nothing is recorded into it", c.ring >> 20);
        }
    }
    let ring = a.ring.as_mut().ok_or("no ring")?;
    if len > ring.cap / 2 {
        return Err("larger than half the ring");
    }
    let mut pos = ring.head.next_multiple_of(ALIGN);
    if pos % ring.cap + len > ring.cap {
        pos = pos.next_multiple_of(ring.cap);
    }
    ring.head = pos + len;
    add(at::RING_BYTES, len);
    Ok((ring.buffer.clone(), pos % ring.cap, Dest::Ring { pos, len }))
}

fn drop_frame(a: &mut Alloc, record_frame: u64) {
    a.dropped_now = true;
    if !a.dropped.contains(&record_frame) {
        a.dropped.push(record_frame);
        add(at::TOGGLE_DROPPED, 1);
    }
    for ch in a.chunks.iter_mut().filter(|ch| ch.busy) {
        for e in ch.entries.iter_mut().filter(|e| e.record_frame == record_frame) {
            e.dropped = true;
        }
    }
}

// ----------------------------------------------------------------------------
// Recording, on the title's recording threads

/// A view a table of the bound pipeline names: the stage, root parameter,
/// entry and the title's record.
pub(crate) struct Named {
    pub(crate) stage: &'static str,
    pub(crate) slot: u8,
    pub(crate) entry: u32,
    pub(crate) view: View,
}

/// What [`after`] copies of an execution [`before`] took.
pub(crate) struct Token {
    list: u64,
    id: u64,
    record_frame: u64,
    outputs: Vec<(Arc<crate::resource::HostTexture>, String, usize)>,
}

/// The texture a view shows: the title's resource and whether it is
/// unordered access.
fn texture_of(view: &View) -> Option<(usize, bool)> {
    let placed = crate::descriptor::host::placed_texture(view);
    let view = placed.as_ref().unwrap_or(view);
    let texture = |r: &usize| crate::resource::buffer_bytes(*r as This).is_none();
    match view {
        View::Shader(r, _) if texture(r) => Some((*r, false)),
        View::Unordered(r, _, _) if texture(r) => Some((*r, true)),
        _ => None,
    }
}

/// The host texture a use of title texture `resource` reaches: the colour
/// twin for unordered access to a depth texture.
fn host_texture(resource: usize, uav: bool) -> Option<Arc<crate::resource::HostTexture>> {
    const DEPTH_STENCIL: u32 = 0x2;
    let copy = crate::resource::host_copy_made(resource as This)?;
    if uav
        && copy.flags() & DEPTH_STENCIL != 0
        && let Some((_, Some(twin))) = crate::resource::host_side(resource as This)
    {
        return Some(twin.colour.clone());
    }
    Some(copy)
}
