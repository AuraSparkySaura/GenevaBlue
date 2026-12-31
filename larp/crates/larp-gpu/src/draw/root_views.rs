/// The host address of a root constant buffer view: its buffer's host
/// copy, or for a constant buffer not 256-byte aligned there (the console
/// needs 16) a copy in upload memory.
/// shortcut: a root view has no size; constant buffers are taken as 64 KiB
/// (cut at their buffer's end).
///
/// `size`: what the engine's setter stored for the view (0: nothing).
fn root_view(list: &HostList, memo: &mut Memo, address: u64, size: u64) -> Option<u64> {
    // A root view at a null address: a buffer of zeros, what a null view
    // reads, and no copy of the memory from 0 on.
    if crate::shadow::in_null_page(address) {
        return crate::shadow::zeros();
    }
    let shadow = memo.find(address, 1, Asker::RootCbv)?;
    let len = shadow.left(address).min(1 << 16);
    let gpu = shadow.gpu(address);
    // Who asks: with the engine's size, it is what the reader may read.
    let ask = if size != 0 { Ask::sized(Who::RootCbv, size) } else { Ask::sizeless(Who::RootCbv) };
    if gpu % 256 == 0 {
        // (Of the fed heap nothing is brought up to date: the list notes what may be read, `HostList::uses_fed`.)
        let read = if shadow.fed() && size != 0 { size.min(len) } else { len };
        shadow.refresh(list, address, read, ask);
        return Some(gpu);
    }
    // Memory the GPU owns: from its host copy, on the card where the list
    // stands.
    if shadow.owned() {
        shadow.refresh(list, address, len, ask);
        if let Some(gpu) = list.card_constants(&shadow, address, len) {
            crate::host::RUNTIME.card_constants[6].fetch_add(1, Ordering::Relaxed);
            return Some(gpu);
        }
        crate::regions::refused(crate::regions::Refused::Constants, address as usize, len as usize);
    }
    let (gpu, to) = list.scratch(len)?;
    list.defer_fill(to, address as *const u8, len as usize, crate::host::StepFrom::FillRoot);
    Some(gpu)
}

/// The user-data dword `USER_VIEW_BIAS` of the root view at `slot` of
/// `roots`: the bytes it begins past 16 in the host copy `find` gives for
/// its address (`State::root_uav`, `State::root_srv`), or in a block
/// of `blocks` the list handed out (on 16 bytes in title memory and in the
/// list's upload memory alike).
/// shortcut: found again here, not taken from the list's slot.
fn view_bias(
    roots: &[Root],
    blocks: &[UploadBlock],
    slot: u8,
    find: impl FnOnce(u64) -> Option<std::sync::Arc<crate::shadow::Shadow>>,
) -> u32 {
    let Some(&Root::View(address, _)) = roots.get(usize::from(slot)) else {
        return 0;
    };
    if blocks.iter().any(|b| b.start <= address && address - b.start < b.len) {
        return (address & 15) as u32;
    }
    find(address).map_or(0, |s| {
        // SAFETY: a live buffer.
        let base = unsafe { s.buffer.GetGPUVirtualAddress() };
        ((s.gpu(address) - base) & 15) as u32
    })
}

/// Brings a root shader resource view at `address` in `shadow` up to date
/// for a draw: with a `size` from the engine's setter (`crate::rootsize`)
/// that many bytes, copied whole at submission with nothing asked of the
/// guards (`Shadow::refresh_exact`); without one `len` bytes from there,
/// as root views always were. Counted either way (diagnostics).
fn refresh_root_srv(list: &HostList, shadow: &std::sync::Arc<crate::shadow::Shadow>, address: u64, size: u64, len: u64) {
    let left = shadow.left(address);
    if size != 0 {
        let len = size.min(left);
        #[cfg(feature = "diagnostics")]
        {
            crate::rootsize::used(false, address, size, len, left);
            crate::finals::view_bound(address as usize, len as usize);
        }
        shadow.refresh_exact(list, address, len, Ask::sized(Who::RootSrvSized, size));
        return;
    }
    #[cfg(feature = "diagnostics")]
    crate::rootsize::used(false, address, size, len, left);
    shadow.refresh(list, address, len, Ask::sizeless(Who::RootSrv));
}

/// Binds host address `gpu` as the root SRV at `param`, or with none the
/// buffer of zeros (`crate::shadow::zeros`): what a null view reads. False
/// if there is nothing to bind.
fn root_srv_at(sent: &mut Sent, list: &HostList, gpu: Option<u64>, param: u32, compute: bool) -> bool {
    let Some(gpu) = gpu.or_else(crate::shadow::zeros) else {
        return false;
    };
    // SAFETY: an open list; the address is in a buffer the list holds, or
    // in the buffer of zeros, which lives as long as the process.
    unsafe { sent.set(list, compute, param, Arg::Srv, gpu) };
    true
}

/// Root constant buffer views that read zeros since the start: the title set none, or no buffer of ours holds its address.
pub(crate) static ZERO_CONSTANTS: AtomicU64 = AtomicU64::new(0);

/// Binds the buffer of zeros as the root constant buffer view at `param`, for one the title did not set or whose
/// `address` nothing of ours holds, and says so. False without the buffer: the draw is dropped then.
#[cold]
fn root_cbv_of_zeros(sent: &mut Sent, list: &HostList, param: u32, compute: bool, program: &str, slot: u8, address: u64) -> bool {
    let n = ZERO_CONSTANTS.fetch_add(1, Ordering::Relaxed) + 1;
    if n <= 8 || n.is_power_of_two() {
        tracing::warn!(n, program, slot, address = format_args!("{address:#x}"), "root view: constants nothing holds, zeros in their place");
    }
    let Some(gpu) = crate::shadow::zeros() else {
        return false;
    };
    // SAFETY: an open list; the buffer of zeros lives as long as the process.
    unsafe { sent.set(list, compute, param, Arg::Cbv, gpu) };
    true
}

/// Root views no branch of a bind had given an address, since the start ([`Sent::none_left`]).
pub(crate) static NO_ADDRESS: AtomicU64 = AtomicU64::new(0);

/// A kind of root argument a bind sends a host list ([`Sent`]).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
enum Arg {
    Srv = 1,
    Cbv,
    Uav,
    Table,
    Constants,
}

/// One root parameter's argument as the host list has it.
#[derive(Default)]
struct Had {
    /// 0 while not known, else the [`Arg`].
    kind: u8,
    /// A view's address or a table's handle.
    value: u64,
    /// A block of constants.
    words: Vec<u32>,
}

/// The root arguments the host list has, by bind point (graphics, compute)
/// and root parameter, as the binds sent them under the root signature set
/// there ([`State::host_roots`]): a bind sends an argument only if it is
/// another than the list has. A list keeps its root arguments from draw to
/// draw while the root signature stays, and vkd3d-proton does not compare
/// them: every set marks its parameter dirty, and the next draw sends the
/// driver what is dirty (the constants, the tables' offsets, the root
/// descriptors), equal or not.
///
/// Known from the root signature's set on ([`Sent::begin`]). Whatever else
/// sets root arguments on the list, a pass of the layer's, sets its own
/// root signature for them, after which the next bind sets the pipeline's
/// again (`State::host_compute_lost`, `State::set_again`). A dword written
/// alone into a block of constants leaves the block not known
/// ([`Sent::forget`]).
#[derive(Default)]
struct Sent {
    had: [Vec<Had>; 2],
}

// Synthetic test only. Subrange writes did not improve GPU time reliably.
#[cfg(test)]
pub(crate) fn root_span(old: &[u32], values: &[u32]) -> std::ops::Range<usize> {
    if old.len() != values.len() {
        return 0..values.len();
    }
    let mut start = 0;
    let mut end = values.len();
    while start < end && old[start] == values[start] { start += 1; }
    while end > start && old[end - 1] == values[end - 1] { end -= 1; }
    start..end
}

#[test]
fn root_updates_reconstruct_the_entire_bound_block() {
    let first = [42u32; 12];
    for mask in 0..4096 {
        let mut next = first;
        for (i, value) in next.iter_mut().enumerate() {
            if mask & (1 << i) != 0 { *value = i as u32; }
        }
        let range = root_span(&first, &next);
        let mut bound = first;
        bound[range.clone()].copy_from_slice(&next[range]);
        assert_eq!(bound, next);
    }
    assert_eq!(root_span(&[], &first), 0..12);
    assert_eq!(root_span(&first, &first[..7]), 0..7);
}

#[test]
fn a_known_dispatch_base_must_be_a_live_compute_constant() {
    let mut sent = Sent::default();
    assert!(!sent.zero_base(0, 0));
    let h = sent.at(true, 0);
    h.kind = Arg::Constants as u8;
    h.words = vec![1, 0];
    assert!(!sent.zero_base(0, 0));
    assert!(sent.zero_base(0, 1));
    assert!(!sent.zero_base(0, 2));
    sent.begin(false);
    assert!(sent.zero_base(0, 1));
    sent.forget(true, 0);
    assert!(!sent.zero_base(0, 1));
    sent.at(true, 0).kind = Arg::Constants as u8;
    sent.begin(true);
    assert!(!sent.zero_base(0, 1));
    sent.at(true, 0).kind = Arg::Table as u8;
    assert!(!sent.zero_base(0, 1));
}

impl Sent {
    fn zero_base(&self, param: u32, word: u32) -> bool {
        self.had[1].get(param as usize).is_some_and(|h| {
            h.kind == Arg::Constants as u8 && h.words.get(word as usize) == Some(&0)
        })
    }

    /// A root signature was set at the bind point: none of its arguments is
    /// known.
    fn begin(&mut self, compute: bool) {
        self.had[usize::from(compute)].iter_mut().for_each(|h| h.kind = 0);
    }

    fn forget(&mut self, compute: bool, param: u32) {
        if let Some(h) = self.had[usize::from(compute)].get_mut(param as usize) {
            h.kind = 0;
        }
    }

    fn at(&mut self, compute: bool, param: u32) -> &mut Had {
        let had = &mut self.had[usize::from(compute)];
        if had.len() <= param as usize {
            had.resize_with(param as usize + 1, Had::default);
        }
        &mut had[param as usize]
    }

    /// Whether each of a stage's root `views` (slot, root parameter) has an address on the list, those that have none
    /// given one here ([`Sent::give_one`]).
    fn none_left(&mut self, list: &HostList, compute: bool, views: &[(u8, u32)], kind: Arg, program: &str) -> bool {
        views.iter().all(|&(slot, param)| {
            let had = self.had[usize::from(compute)].get(param as usize);
            had.is_some_and(|h| h.kind != 0 && h.value != 0) || self.give_one(list, compute, param, kind, program, slot)
        })
    }

    /// Gives the root view at `param` an address, for want of any: the buffer of zeros to read, the stand-in nothing
    /// reads to write. The card takes a root view that was never set as address 0, reads or writes there, and is lost.
    #[cold]
    fn give_one(&mut self, list: &HostList, compute: bool, param: u32, kind: Arg, program: &str, slot: u8) -> bool {
        let n = NO_ADDRESS.fetch_add(1, Ordering::Relaxed) + 1;
        if n <= 8 || n.is_power_of_two() {
            tracing::warn!(n, program, slot, ?kind, "root view: left without an address, given one here");
        }
        if slot == larp_shader::emit::SLOT_LISTS || slot == larp_shader::emit::SLOT_TABLES {
            // A table, not an address: as it was.
            return true;
        }
        let Some(gpu) = (if kind == Arg::Uav { crate::rt::stand_in() } else { crate::shadow::zeros() }) else {
            return false;
        };
        // SAFETY: an open list; both buffers live as long as the process.
        unsafe { self.set(list, compute, param, kind, gpu) };
        true
    }

    /// Sets the view at address `value`, or the table at handle `value`, at
    /// root parameter `param`, unless the list has it there.
    ///
    /// # Safety
    /// An open list with the root signature of `param` set; the address is
    /// in memory that lives until the list has run, the handle in the bound
    /// heap.
    unsafe fn set(&mut self, list: &HostList, compute: bool, param: u32, kind: Arg, value: u64) {
        use crate::tablefill::{N, add};
        let table = kind == Arg::Table;
        let had = self.at(compute, param);
        if (had.kind, had.value) == (kind as u8, value) {
            add(if table { N::RootTablesSame } else { N::RootViewsSame }, 1);
            return;
        }
        (had.kind, had.value) = (kind as u8, value);
        add(if table { N::RootTables } else { N::RootViews }, 1);
        // (a compute argument belongs to a dispatch: nothing of it behind a mesh pipeline)
        let l = if compute { list.list() } else { list.raw() };
        // SAFETY: the caller's.
        unsafe {
            match (kind, compute) {
                (Arg::Srv, false) => l.SetGraphicsRootShaderResourceView(param, value),
                (Arg::Srv, true) => l.SetComputeRootShaderResourceView(param, value),
                (Arg::Cbv, false) => l.SetGraphicsRootConstantBufferView(param, value),
                (Arg::Cbv, true) => l.SetComputeRootConstantBufferView(param, value),
                (Arg::Uav, false) => l.SetGraphicsRootUnorderedAccessView(param, value),
                (Arg::Uav, true) => l.SetComputeRootUnorderedAccessView(param, value),
                (Arg::Table, false) => l.SetGraphicsRootDescriptorTable(param, D3D12_GPU_DESCRIPTOR_HANDLE { ptr: value }),
                (Arg::Table, true) => l.SetComputeRootDescriptorTable(param, D3D12_GPU_DESCRIPTOR_HANDLE { ptr: value }),
                (Arg::Constants, _) => unreachable!("constants are set whole (Sent::constants)"),
            }
        }
    }

    /// Sets the constants `values`, the whole of root parameter `param`,
    /// unless the list has them there.
    ///
    /// # Safety
    /// An open list with the root signature of `param` set; `values` covers
    /// the parameter.
    unsafe fn constants(&mut self, list: &HostList, compute: bool, param: u32, values: &[u32]) {
        use crate::tablefill::{N, add};
        let had = self.at(compute, param);
        if had.kind == Arg::Constants as u8 && had.words == values {
            add(N::RootConstantsSame, 1);
            return;
        }
        had.kind = Arg::Constants as u8;
        had.words.clear();
        had.words.extend_from_slice(values);
        add(N::RootConstants, 1);
        let (l, count) = (if compute { list.list() } else { list.raw() }, values.len() as u32);
        // SAFETY: the caller's.
        unsafe {
            if compute {
                l.SetComputeRoot32BitConstants(param, count, values.as_ptr().cast(), 0);
            } else {
                l.SetGraphicsRoot32BitConstants(param, count, values.as_ptr().cast(), 0);
            }
        }
    }
}

macro_rules! once {
    ($($arg:tt)*) => {{
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| tracing::warn!($($arg)*));
    }};
}

fn set(roots: &mut Vec<Root>, slot: u32, root: Root) {
    let slot = slot as usize;
    if roots.len() <= slot {
        roots.resize(slot + 1, Root::None);
    }
    roots[slot] = root;
}
