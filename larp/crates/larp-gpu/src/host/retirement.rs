/// A retired object, dropped on whatever thread finishes the submission.
struct Retired(#[allow(dead_code)] Box<dyn std::any::Any>);
// SAFETY: what is retired is D3D12 objects (free-threaded) and the
// reference-counted wrappers holding them, dropped once.
unsafe impl Send for Retired {}

/// Milliseconds since the first call.
pub(crate) fn now_ms() -> u64 {
    static EPOCH: OnceLock<std::time::Instant> = OnceLock::new();
    EPOCH.get_or_init(std::time::Instant::now).elapsed().as_millis() as u64
}


/// Moves [`COARSE_MS`] to the clock (never back, whichever thread moves it
/// last).
pub(crate) fn tick() {
    RUNTIME.coarse_ms.fetch_max(now_ms(), Ordering::Relaxed);
}

/// This moment, for telling later how long ago it was ([`long_ago`]): the
/// frames begun so far (high half, `crate::frame::current`) and tenths of a
/// second since the start, by [`COARSE_MS`] (the clock itself until that is
/// first moved). Host copies of title memory and host textures note when
/// they were last used with it.
pub(crate) fn moment() -> u64 {
    let ms = match RUNTIME.coarse_ms.load(Ordering::Relaxed) {
        0 => now_ms(),
        ms => ms,
    };
    (crate::frame::current() << 32) | ((ms / 100) & 0xffff_ffff)
}

/// A number no earlier call gave, never 0: what a container of the bind
/// path's takes each time it is emptied (a host list's [`HostList::id`] at
/// its reset), so that a note of the number says "this container, with
/// nothing emptied since", whichever list or state is pooled and used again.
pub(crate) fn fresh_id() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// Notes in `used` that it was used at this [`moment`]: stored only where
/// that changes, so that threads binding the same object within a tenth of
/// a second read its line and leave it shared.
pub(crate) fn note_used(used: &std::sync::atomic::AtomicU64) {
    let now = moment();
    if used.load(Ordering::Relaxed) != now {
        used.store(now, Ordering::Relaxed);
    }
}

/// Whether `moment` lies at least `ms` milliseconds and `frames` frames
/// back. Both: at seconds per frame, what every frame uses is not touched
/// for seconds, and at many frames per second not for many frames. (A title
/// that never waits for frames has no frame count: nothing is then idle.)
pub(crate) fn long_ago(moment: u64, ms: u64, frames: u64) -> bool {
    let now = self::moment();
    let tenths = (now & 0xffff_ffff).saturating_sub(moment & 0xffff_ffff);
    (now >> 32).saturating_sub(moment >> 32) >= frames && tenths * 100 >= ms
}

/// Available physical RAM on the host in bytes, from `GlobalMemoryStatusEx`, with what `crate::cushion` holds.
pub(crate) fn available_physical_ram() -> Option<u64> {
    crate::cardmem::shared::status().ok().map(|s| s.ullAvailPhys + crate::cushion::held())
}

/// Effective idle timeout (in milliseconds) for system-RAM caches (loose
/// shadows), scaled down
/// when free physical RAM is low. Never returns less than 2,000 ms.
pub(crate) fn ram_idle_ms(avail_phys: Option<u64>) -> u64 {
    const GIB: u64 = 1024 * 1024 * 1024;
    const NORMAL_MS: u64 = 10_000;
    const MODERATE_MS: u64 = 5_000;
    const HIGH_MS: u64 = 2_000;
    let Some(avail) = avail_phys else {
        return NORMAL_MS;
    };
    if avail < 2 * GIB {
        HIGH_MS
    } else if avail < 4 * GIB {
        MODERATE_MS
    } else {
        NORMAL_MS
    }
}

/// How many references are held on a host object (its COM count): ours
/// all, since the host's views and commands hold none. A buffer or texture
/// with one is held by its owner alone: no descriptor slot keeps it
/// (`HostHeap::kept`) and no list (`HostList::keep`).
pub(crate) fn references(object: &impl Interface) -> u32 {
    type Method = unsafe extern "system" fn(*mut std::ffi::c_void) -> u32;
    let raw = object.as_raw();
    // SAFETY: a live COM object, whose first three methods are those of
    // `IUnknown` (query, add a reference, release one); the pair leaves the
    // count as it was, and the release returns it. The first is not called.
    unsafe {
        let methods = *raw.cast::<*const [Method; 3]>();
        ((*methods)[1])(raw);
        ((*methods)[2])(raw)
    }
}

/// Once a second, before a submission starts: lets go of what nothing
/// names any more (copies of windows of title memory).
fn sweep() {
    tick();
    // Staged views, every few frames (`crate::descriptor::stage`).
    crate::descriptor::stage::sweep();
    static LAST: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let now = now_ms();
    let last = LAST.load(Ordering::Relaxed);
    if now < last + 1000
        || LAST
            .compare_exchange(last, now, Ordering::Relaxed, Ordering::Relaxed)
            .is_err()
    {
        return;
    }
    crate::pipeline::save_lists_soon();
    crate::shadow::let_go_idle();
}

/// The number of the last submission finished (waited for, or landed).
pub(crate) fn finished() -> u64 {
    RUNTIME.finished.load(Ordering::Acquire)
}

/// The number of the last submission started.
pub(crate) fn started() -> u64 {
    RUNTIME.started.load(Ordering::Acquire)
}

/// `note_buffers=1`: whether host objects of 1 MiB or more are
/// logged as they are made and as they go ([`note_buffer`], [`note_texture`]).
fn notes_on() -> bool {
    larp_core::config::active().note_buffers.unwrap_or(false)
}

/// `note_buffers=1`: a log line for each host buffer of 1 MiB or
/// more as it is made (what it is for, its size, its address on the card),
/// and one as the host destroys it ([`Gone`]), to name the objects whose
/// memory a fault report's address lay in: the report lists every range
/// that ever held the address, with the times it was bound and unbound.
pub(crate) fn note_buffer(what: &'static str, buffer: &ID3D12Resource, size: u64) {
    // SAFETY: a plain query of a buffer.
    let at = unsafe { buffer.GetGPUVirtualAddress() };
    own_made(at, size, what);
    if size < (1 << 20) || !notes_on() {
        return;
    }
    tracing::debug!(what, size, at = format_args!("{at:#x}"), "noted host objects: a buffer made");
    Gone::attach(buffer, what, format!("size={size} at={at:#x}"));
}

/// Every host buffer of the layer's own that [`note_buffer`] saw made, by
/// its address on the card: its size and what it is for. Kept in every
/// build for the device-removed report ([`own_near`]): a page fault outside
/// every copy of title memory cannot be placed without it. An entry stays after its buffer has gone (the report
/// says "made as"); a buffer made later at the same address replaces it.
static OWN_BUFFERS: std::sync::Mutex<std::collections::BTreeMap<u64, (u64, &'static str)>> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());

/// The most entries [`OWN_BUFFERS`] keeps (pooled buffers come back at the
/// same addresses; past this, new addresses are counted and not kept).
const OWN_BUFFERS_MOST: usize = 1 << 17;

/// Buffers [`OWN_BUFFERS`] did not keep for being full.
static OWN_BUFFERS_PAST: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn own_made(at: u64, size: u64, what: &'static str) {
    if at == 0 {
        return;
    }
    let mut own = OWN_BUFFERS.lock().unwrap_or_else(|e| e.into_inner());
    if own.len() >= OWN_BUFFERS_MOST && !own.contains_key(&at) {
        OWN_BUFFERS_PAST.fetch_add(1, Ordering::Relaxed);
        return;
    }
    own.insert(at, (size, what));
}

/// For device-removed reports: where host GPU address `va` lies among the
/// layer's own buffers ([`OWN_BUFFERS`]): inside one, or how far past the
/// end of the nearest below it, and the nearest above.
pub(crate) fn own_near(va: u64) -> String {
    let own = OWN_BUFFERS.lock().unwrap_or_else(|e| e.into_inner());
    own_near_in(&own, va, OWN_BUFFERS_PAST.load(Ordering::Relaxed))
}

fn own_near_in(own: &std::collections::BTreeMap<u64, (u64, &'static str)>, va: u64, past: u64) -> String {
    let mut text = match own.range(..=va).next_back() {
        Some((&at, &(size, what))) if va - at < size => {
            format!("; inside a buffer of ours made as {what}: {at:#x}+{size:#x}, offset {:#x}", va - at)
        }
        Some((&at, &(size, what))) => format!(
            "; {:#x} bytes past the end of the nearest buffer of ours below it, made as {what}: {at:#x}+{size:#x}",
            va - at - size
        ),
        None => "; no buffer of ours below it".to_owned(),
    };
    if let Some(above) = va.checked_add(1)
        && let Some((&at, &(size, what))) = own.range(above..).next()
    {
        text.push_str(&format!("; the nearest of ours above: {at:#x}+{size:#x} made as {what}, {:#x} bytes on", at - va));
    }
    text.push_str(&format!(" ({} buffers of ours known, {past} not kept)", own.len()));
    text
}

#[cfg(test)]
mod own_buffers_tests {
    use super::own_near_in;

    fn map(entries: &[(u64, u64, &'static str)]) -> std::collections::BTreeMap<u64, (u64, &'static str)> {
        entries.iter().map(|&(at, size, what)| (at, (size, what))).collect()
    }

    #[test]
    fn inside_past_and_none() {
        let own = map(&[(0x1000, 0x1000, "upload"), (0x8000, 0x100, "scratch")]);
        let inside = own_near_in(&own, 0x1800, 0);
        assert!(inside.starts_with("; inside a buffer of ours made as upload: 0x1000+0x1000, offset 0x800"), "{inside}");
        // The first byte past a buffer's end is past it by 0, not inside.
        let past = own_near_in(&own, 0x2000, 0);
        assert!(past.starts_with("; 0x0 bytes past the end of the nearest buffer of ours below it, made as upload"), "{past}");
        assert!(past.contains("the nearest of ours above: 0x8000+0x100 made as scratch, 0x6000 bytes on"), "{past}");
        let none = own_near_in(&own, 0x10, 3);
        assert!(none.starts_with("; no buffer of ours below it"), "{none}");
        assert!(none.ends_with("(2 buffers of ours known, 3 not kept)"), "{none}");
        // The top address: nothing above, and no overflow.
        assert!(!own_near_in(&own, u64::MAX, 0).contains("above"));
    }
}

/// `note_buffers=1`: as [`note_buffer`], for a host texture of 1 MiB
/// or more (by the host's allocation size). D3D12 gives a texture no address
/// on the card: the fault report names its range by the image's size, levels
/// and format, so its line gives those.
pub(crate) fn note_texture(what: &'static str, texture: &ID3D12Resource) {
    if !notes_on() {
        return;
    }
    let Some(host) = host() else { return };
    // SAFETY: plain queries of a live texture and the device.
    let (desc, size) = unsafe {
        let desc = texture.GetDesc();
        (desc, host.device.GetResourceAllocationInfo(0, &[desc]).SizeInBytes)
    };
    if size < (1 << 20) {
        return;
    }
    let shape = format!(
        "size={size} {}x{}x{} levels={} format={} flags={:#x}",
        desc.Width, desc.Height, desc.DepthOrArraySize, desc.MipLevels, desc.Format.0, desc.Flags.0
    );
    tracing::debug!(what, "noted host objects: a texture made, {shape}");
    Gone::attach(texture, what, shape);
}

