/// What a noted host object was, logged when the host destroys the object:
/// kept as private data of the object, which the host releases when it
/// destroys it, after it gave back the object's memory (vkd3d-proton
/// `d3d12_resource_destroy`, as D3D12 does). A minimal COM object: its first
/// field is the table of `IUnknown`'s three methods.
#[repr(C)]
struct Gone {
    methods: &'static GoneMethods,
    refs: AtomicU32,
    what: &'static str,
    shape: String,
    /// The object, as [`LET_GO`] has it.
    #[cfg(feature = "diagnostics")]
    object: usize,
}

#[repr(C)]
struct GoneMethods {
    query: unsafe extern "system" fn(*mut std::ffi::c_void, *const windows::core::GUID, *mut *mut std::ffi::c_void) -> windows::core::HRESULT,
    add_ref: unsafe extern "system" fn(*mut std::ffi::c_void) -> u32,
    release: unsafe extern "system" fn(*mut std::ffi::c_void) -> u32,
}

/// The key of [`Gone`] in an object's private data.
const GONE_KEY: windows::core::GUID = windows::core::GUID::from_u128(0x5d1c_7a3e_9b42_4f0e_8c61_2a7d_e3b9_0f14);

static GONE_METHODS: GoneMethods = GoneMethods { query: Gone::query, add_ref: Gone::add_ref, release: Gone::release };

impl Gone {
    /// Gives `object` a [`Gone`] that logs `what` and `shape` when the host
    /// destroys it.
    fn attach(object: &ID3D12Resource, what: &'static str, shape: String) {
        Gone::attach_as(object, &GONE_KEY, what, shape);
    }

    /// [`Gone::attach`] under `key`: an object has one `Gone` for each key.
    fn attach_as(object: &ID3D12Resource, key: &windows::core::GUID, what: &'static str, shape: String) {
        let gone = Box::into_raw(Box::new(Gone {
            methods: &GONE_METHODS,
            refs: AtomicU32::new(1),
            what,
            shape,
            #[cfg(feature = "diagnostics")]
            object: object.as_raw() as usize,
        }));
        // SAFETY: a COM object of ours, its first field its method table;
        // the `IUnknown` made here owns the reference it was made with.
        let unknown = unsafe { windows::core::IUnknown::from_raw(gone.cast()) };
        // SAFETY: a plain call on a live object; the host takes a reference
        // of its own.
        if let Err(e) = unsafe { object.SetPrivateDataInterface(key, &unknown) } {
            tracing::warn!(error = %e, what, "noted host objects: one takes no private data; its end is not said");
        }
    }

    unsafe extern "system" fn query(
        this: *mut std::ffi::c_void,
        iid: *const windows::core::GUID,
        out: *mut *mut std::ffi::c_void,
    ) -> windows::core::HRESULT {
        if out.is_null() {
            return windows::Win32::Foundation::E_POINTER;
        }
        // SAFETY: the caller passes an interface id and a place for the answer.
        unsafe {
            if !iid.is_null() && *iid == windows::core::IUnknown::IID {
                Gone::add_ref(this);
                *out = this;
                return windows::Win32::Foundation::S_OK;
            }
            *out = std::ptr::null_mut();
        }
        windows::Win32::Foundation::E_NOINTERFACE
    }

    unsafe extern "system" fn add_ref(this: *mut std::ffi::c_void) -> u32 {
        // SAFETY: a live `Gone`.
        unsafe { &*this.cast::<Gone>() }.refs.fetch_add(1, Ordering::Relaxed) + 1
    }

    unsafe extern "system" fn release(this: *mut std::ffi::c_void) -> u32 {
        // SAFETY: a live `Gone`.
        let left = unsafe { &*this.cast::<Gone>() }.refs.fetch_sub(1, Ordering::AcqRel) - 1;
        if left == 0 {
            // SAFETY: the last reference: made by `Box::into_raw` in `attach`.
            let gone = unsafe { Box::from_raw(this.cast::<Gone>()) };
            #[cfg(feature = "diagnostics")]
            if gone.what == crate::shows::WHAT {
                crate::shows::gone(gone.object, &gone.shape);
                return left;
            }
            tracing::debug!(what = gone.what, "noted host objects: one gone, {}", gone.shape);
            #[cfg(feature = "diagnostics")]
            if gone.what == LET_GO_WHAT {
                let mut let_go = RUNTIME.let_go.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(map) = let_go.as_mut() {
                    map.remove(&gone.object);
                    RUNTIME.let_go_n.store(map.len(), Ordering::Relaxed);
                }
            }
        }
        left
    }
}

/// The key of `crate::shows`'s [`Gone`] in an object's private data.
#[cfg(feature = "diagnostics")]
const SHOWN_KEY: windows::core::GUID = windows::core::GUID::from_u128(0x5d1c_7a3e_9b42_4f0e_8c61_2a7d_e3b9_0f16);

/// Diagnostics (`crate::shows`): `object`, written into a descriptor for
/// the first time, tells that record its end, with `shape`.
#[cfg(feature = "diagnostics")]
pub(crate) fn watch_shown(object: &ID3D12Resource, shape: String) {
    Gone::attach_as(object, &SHOWN_KEY, crate::shows::WHAT, shape);
}

#[cfg(feature = "diagnostics")]
const LET_GO_WHAT: &str = "a texture let go at a held slot's null";
/// The key of [`LET_GO`]'s [`Gone`] in a texture's private data.
#[cfg(feature = "diagnostics")]
const LET_GO_KEY: windows::core::GUID = windows::core::GUID::from_u128(0x5d1c_7a3e_9b42_4f0e_8c61_2a7d_e3b9_0f15);

/// Diagnostics ([`LET_GO`]): the host slot `slot` of the title slot at
/// `handle` is made null while the title's pool has not the slot back, and
/// lets go of `texture`, which it showed (the caller holds `texture` by a
/// reference of its own beside the slot's). `others`: the other slots of
/// the heap that keep the texture, how many and the first of them; asked
/// only when something beside the slot holds it, and at most
/// [`LET_GO_LOOKS`] times a frame (it walks the heap's slots).
#[cfg(feature = "diagnostics")]
pub(crate) fn let_go_at_null(texture: &ID3D12Resource, slot: u32, handle: u64, showed: &str, others: impl FnOnce() -> (usize, Vec<u32>)) {
    /// The walks of the heap a frame, and the lines since the start.
    const LET_GO_LOOKS: u64 = 8;
    const LET_GO_SAID: u64 = 4000;
    static LOOKS: Mutex<(u64, u64)> = Mutex::new((u64::MAX, 0));
    static SAID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let raw = texture.as_raw() as usize;
    let frame = crate::frame::current();
    // (The slot's reference and the caller's.)
    let beside = references(texture).saturating_sub(2);
    // SAFETY: a plain query of a live texture.
    let d = unsafe { texture.GetDesc() };
    let shape = format!(
        "{}x{}x{} levels={} format={} flags={:#x}",
        d.Width, d.Height, d.DepthOrArraySize, d.MipLevels, d.Format.0, d.Flags.0
    );
    let slots = if beside == 0 {
        "none looked for".to_string()
    } else {
        let look = {
            let mut looks = LOOKS.lock().unwrap_or_else(|e| e.into_inner());
            if looks.0 != frame {
                *looks = (frame, 0);
            }
            looks.1 += 1;
            looks.1 <= LET_GO_LOOKS
        };
        if look {
            let (n, first) = others();
            format!("{n} {first:?}")
        } else {
            "not looked for (the frame's walks are spent)".to_string()
        }
    };
    let said = format!(
        "slot {slot} at {handle:#x}, frame {frame}, {shape}, object {raw:#x}; it showed {showed}; references beside the slot's {beside} (other slots of the heap, lists, staged views, the texture's owner); other slots that keep it: {slots}"
    );
    let first = {
        let mut let_go = RUNTIME.let_go.lock().unwrap_or_else(|e| e.into_inner());
        let map = let_go.get_or_insert_with(Default::default);
        let first = map.insert(raw, said.clone()).is_none();
        RUNTIME.let_go_n.store(map.len(), Ordering::Relaxed);
        first
    };
    if SAID.fetch_add(1, Ordering::Relaxed) < LET_GO_SAID {
        tracing::trace!("freed view slots: a held slot's null lets go of a host texture{}: {said}", if first { "" } else { " (let go by another such null before)" });
    }
    if first {
        name(texture, || format!("let go at null: slot {slot} frame {frame} {shape}"));
        Gone::attach_as(texture, &LET_GO_KEY, LET_GO_WHAT, said);
    }
}

/// Diagnostics ([`LET_GO`]): host slot `slot` is made of `texture`; said
/// if a held slot's null let go of that texture and the host has not
/// destroyed it since.
#[cfg(feature = "diagnostics")]
pub(crate) fn shown_after_let_go(texture: &ID3D12Resource, slot: u32, by: &str) {
    if RUNTIME.let_go_n.load(Ordering::Relaxed) == 0 {
        return;
    }
    static SAID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let let_go = RUNTIME.let_go.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(said) = let_go.as_ref().and_then(|map| map.get(&(texture.as_raw() as usize)))
        && SAID.fetch_add(1, Ordering::Relaxed) < 400
    {
        tracing::debug!(
            "freed view slots: slot {slot} is made ({by}) of a host texture a held slot's null let go of (frame {}): {said}",
            crate::frame::current()
        );
    }
}

/// geneva (24 Dec 2026): how many submissions past those running when it is let go of an object waits for, and a piece of
/// our heaps before it is taken again (`retire_behind=<submissions>`; 0 when not set: none, and at once where
/// nothing runs).
///
/// A submission counts as started only once its lists are planned (`Host::submit`), and a list recorded and not yet
/// sent, or held back for a value, counts nowhere. The title's other threads let go of textures, view slots and copies of
/// its memory at any time: what they let go of in between waited for the submissions before it alone, and at once where
/// the card stood still, which it does at the end of every frame that is held to the screen. The card then reads freed
/// memory: a page fault, the device lost. (The newer builds of this layer close the first of these gaps by counting a
/// submission from its first moment, `enter_submit_guard`.) On an Arc 140T the device was lost after 1 to 11 minutes.
pub(crate) fn retire_behind() -> u64 {
    static BEHIND: OnceLock<u64> = OnceLock::new();
    *BEHIND.get_or_init(|| {
        let n = larp_core::config::active().retire_behind.unwrap_or(0);
        if n > 0 {
            tracing::info!(submissions = n, "what is let go of waits for this many submissions more than those running (retire_behind)");
        }
        n
    })
}

/// What waits longer than this goes with the submissions that ran when it was let go of: where hardly any are sent (a
/// load, a menu), the count alone would hold everything a load lets go of.
const BEHIND_MS: u64 = 2000;

/// An object let go of, and what it waits for.
struct RetiredAt {
    /// The submissions started when it was let go of.
    base: u64,
    /// And with those it waits for besides ([`retire_behind`]).
    until: u64,
    /// When ([`now_ms`]).
    ms: u64,
    object: Retired,
}

/// Whether what was let go of at `ms` behind submission `base`, to wait until `until`, may go at `now`.
pub(crate) fn may_go((base, until, ms): (u64, u64, u64), finished: u64, now: u64) -> bool {
    until <= finished || (base <= finished && now.saturating_sub(ms) > BEHIND_MS)
}

/// Drops `object` once every submission running now has finished, and [`retire_behind`] more: at once if none is running
/// and none is asked for besides.
pub(crate) fn retire<T: 'static>(object: T) {
    let behind = retire_behind();
    let started = RUNTIME.started.load(Ordering::Acquire);
    if behind == 0 && started <= RUNTIME.finished.load(Ordering::Acquire) {
        RUNTIME.retirements[0].fetch_add(1, Ordering::Relaxed);
        drop(object);
        return;
    }
    RUNTIME.retirements[1].fetch_add(1, Ordering::Relaxed);
    let at = RetiredAt { base: started, until: started + behind, ms: now_ms(), object: Retired(Box::new(object)) };
    RUNTIME.retired.lock().unwrap_or_else(|e| e.into_inner()).push_back(at);
}

/// Drops what waited for submissions up to `finished`, oldest first. (Two threads that let go of something at the same
/// moment may stand in the other order: the later one then goes with the next submission.)
fn bury(finished: u64) {
    let now = now_ms();
    crate::heaps::settle(finished, now);
    let done: Vec<RetiredAt> = {
        let mut retired = RUNTIME.retired.lock().unwrap_or_else(|e| e.into_inner());
        let n = retired.iter().take_while(|r| may_go((r.base, r.until, r.ms), finished, now)).count();
        retired.drain(..n).collect()
    };
    for r in done {
        drop(r.object);
    }
}

#[cfg(test)]
#[test]
fn what_is_let_go_of_waits_behind_the_submissions_to_come() {
    // Let go of while submission 10 was the last started, 120 more asked for.
    let at = (10, 130, 5000);
    assert!(!may_go(at, 9, 5001));
    assert!(!may_go(at, 10, 5001), "the one being prepared then may name it");
    assert!(!may_go(at, 129, 5900));
    assert!(may_go(at, 130, 5900));
    // Hardly anything is sent: with the ones that ran, after a while.
    assert!(!may_go(at, 9, 60_000));
    assert!(may_go(at, 10, 7001));
    // None asked for: as before.
    assert!(may_go((10, 10, 5000), 10, 5000) && !may_go((10, 10, 5000), 9, 5000));
}

