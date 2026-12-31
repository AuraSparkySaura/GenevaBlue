/// Whether device-removed data is on (`d3d12_dred`, in every
/// build): the runtime keeps each list's commands by kind and how far the
/// card came in it, and names what a faulting address lies in. A diagnostics
/// build notes every command for it ([`HostList::note_op`]); a build
/// without, the program of each of the title's draws and dispatches
/// ([`HostList::note_program`]), so the report of either names the programs
/// the card stood in.
pub(crate) fn dred_on() -> bool {
    larp_core::config::active().d3d12_dred.unwrap_or(false)
}

/// geneva (24 Dec 2026): with device-removed data on, whether the card writes where it is only at the layer's own
/// labels (`dred_labels_only = 1`) and not after every command. On an Arc 140T each command waits for the one before it
/// where that is written behind it: 2,000 small dispatches with nothing between them took 3.6 ms of the card's time,
/// 0.1 without; one with a barrier before it 2.8 to 3.4 us, 1.3 to 1.6 without. The labels: the first of the title's
/// draws and dispatches in a list and every [`LABEL_EVERY`]th after it ([`HostList::note_program`]), and the lists of the
/// layer's own ([`label`]). With the trial flag `every_label` each draw and dispatch has one, to say what that costs.
pub(crate) fn dred_labels_only() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| dred_on() && larp_core::config::active().dred_labels_only.unwrap_or(false))
}

/// See [`dred_labels_only`].
#[cfg(not(feature = "diagnostics"))]
const LABEL_EVERY: u32 = 64;

/// A label in a list of the layer's own, for the loss report (`dred_labels_only`).
pub(crate) fn label(list: &ID3D12GraphicsCommandList, text: &str) {
    if dred_labels_only() {
        let text: Vec<u16> = text.encode_utf16().chain([0]).collect();
        // SAFETY: an open list; the text is copied when recorded.
        unsafe { list.SetMarker(0, Some(text.as_ptr().cast()), 2 * text.len() as u32) };
    }
}

/// geneva: whether the layer notes each command when `d3d12_dred` is on: yes unless
/// `dred_notes=0`.
#[cfg(feature = "diagnostics")]
pub(crate) fn dred_notes() -> bool {
    larp_core::config::active().dred_notes.unwrap_or(true)
}




/// Whether each list of a submission runs and is timed on its own, slow
/// ones logged with their commands (`gpu_timing`, diagnostics
/// builds; the commands are noted with `d3d12_dred` on).
#[cfg(feature = "diagnostics")]
fn timing() -> bool {
    larp_core::config::active().gpu_timing.unwrap_or(false)
}

/// [`timing`] for the other modules.
#[cfg(feature = "diagnostics")]
pub(crate) fn timing_run() -> bool {
    timing()
}

/// The heap a host resource was made in, as the device says
/// (diagnostics): its type, and for a custom heap its memory pool (L0 the
/// PC's memory, L1 the card's) and CPU page property.
#[cfg(feature = "diagnostics")]
pub(crate) fn heap_kind(resource: &ID3D12Resource) -> String {
    let mut heap = D3D12_HEAP_PROPERTIES::default();
    // SAFETY: a plain query of a live resource.
    if unsafe { resource.GetHeapProperties(Some(&mut heap), None) }.is_err() {
        return "heap unknown (reserved?)".into();
    }
    match heap.Type.0 {
        1 => "default".into(),
        2 => "upload (PC memory)".into(),
        3 => "readback (PC memory)".into(),
        5 => "gpu-upload (card memory)".into(),
        4 => format!(
            "custom {} cpu-page {}",
            match heap.MemoryPoolPreference.0 {
                1 => "L0 (PC memory)",
                2 => "L1 (card memory)",
                _ => "pool unknown",
            },
            match heap.CPUPageProperty.0 {
                1 => "not-available",
                2 => "write-combine",
                3 => "write-back",
                _ => "unknown",
            }
        ),
        t => format!("type {t}"),
    }
}

/// Whether host objects are named: with device-removed data on, whose
/// report names the allocations a page fault hit; with NVIDIA's Aftermath
/// on (`crate::aftermath`, a build with the `aftermath` feature), whose dump names the resource a faulting
/// address lay in, alive or destroyed; or with `name_objects` set
/// (in every build), for a report taken outside the program: the same dump
/// through Nsight's crash-dump monitor (under vkd3d-proton the names reach
/// the driver only with `debug_utils` in `VKD3D_CONFIG`).
/// `crate::aftermath::wanted`, in a build with the `aftermath` feature.
fn aftermath_wanted() -> bool {
    #[cfg(feature = "aftermath")]
    return crate::aftermath::wanted();
    #[cfg(not(feature = "aftermath"))]
    false
}

pub(crate) fn names_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        dred_on() || aftermath_wanted() || larp_core::config::active().name_objects.unwrap_or(false)
    })
}

/// Names a host object for such a report ([`names_on`]).
pub(crate) fn name(object: &impl Interface, text: impl FnOnce() -> String) {
    if names_on()
        && let Ok(object) = object.cast::<ID3D12Object>()
    {
        // SAFETY: a plain call on a live object.
        let _ = unsafe { object.SetName(&windows::core::HSTRING::from(text())) };
    }
}

