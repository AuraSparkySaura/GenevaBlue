// The audio coprocessor.

#[cfg(test)]
const LOAD_FLOWGRAPH: u32 = 1;
const REGISTER_MESSAGES: u32 = 2;
const UNREGISTER_MESSAGES: u32 = 3;

const COMMAND_COMPLETED: u32 = 0x10;
const DISCONNECTED: u32 = 0x80;

/// Audio frames of 128 samples at 48 kHz.
const FRAMES_PER_SECOND: u64 = 375;

#[repr(C, packed)]
#[derive(Clone, Copy)]
struct Message {
    kind: u32,
    dropped: u32,
    usec: u32,
    data: [u8; 16],
}

struct State {
    connected: bool,
    /// Message kinds the title registered for.
    mask: u32,
    messages: VecDeque<Message>,
    /// Queue size given to `connect`.
    capacity: usize,
    /// Messages lost to a full queue since the last one queued.
    dropped: u32,
    since: Instant,
}

impl State {
    fn usec(&self) -> u64 {
        self.since.elapsed().as_micros() as u64
    }

    fn frame(&self) -> u32 {
        (self.usec() * FRAMES_PER_SECOND / 1_000_000) as u32
    }

    /// Queues a registered message; a full queue drops it and counts it in
    /// the next one that fits.
    fn post(&mut self, kind: u32, data: &[u8]) {
        if self.mask & kind == 0 {
            return;
        }
        if self.messages.len() >= self.capacity {
            self.dropped = self.dropped.saturating_add(1);
            tracing::trace!(kind, dropped = self.dropped, "audio coprocessor: message dropped");
            return;
        }
        let mut message = Message {
            kind,
            dropped: std::mem::take(&mut self.dropped),
            usec: self.usec() as u32,
            data: [0; 16],
        };
        message.data[..data.len()].copy_from_slice(data);
        self.messages.push_back(message);
    }
}

/// The interface object: its method table, then our state.
#[repr(C)]
pub struct Acp {
    vtable: &'static AcpMethods,
    state: Mutex<State>,
}

#[repr(C)]
struct AcpMethods {
    connect: extern "system" fn(*mut Acp, u32, u32) -> HRESULT,
    disconnect: extern "system" fn(*mut Acp) -> HRESULT,
    submit: extern "system" fn(*mut Acp, u32, u64, u32, *const c_void, u32) -> HRESULT,
    pop_message: extern "system" fn(*mut Acp, *mut Message) -> bool,
    message_count: extern "system" fn(*mut Acp) -> u32,
    release: extern "system" fn(*mut Acp),
}

static ACP_METHODS: AcpMethods = AcpMethods {
    connect,
    disconnect,
    submit,
    pop_message,
    message_count,
    release,
};

fn state(this: *mut Acp) -> MutexGuard<'static, State> {
    // SAFETY: title code calls methods on the object `AcpHalCreate` made,
    // which lives until `release`.
    lock(unsafe { &(*this).state })
}

extern "system" fn connect(this: *mut Acp, commands: u32, messages: u32) -> HRESULT {
    if this.is_null() || commands == 0 {
        return E_INVALIDARG;
    }
    let mut state = state(this);
    if state.connected { return E_FAIL; }
    if messages as usize > (32 << 20) / std::mem::size_of::<Message>() { return E_OUTOFMEMORY; }
    state.connected = true;
    state.capacity = messages as usize;
    S_OK
}

extern "system" fn disconnect(this: *mut Acp) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    let mut state = state(this);
    if !state.connected {
        return E_FAIL;
    }
    state.post(DISCONNECTED, &[]);
    state.connected = false;
    S_OK
}

/// Validate a complete notification word. Hold the heap lock over the
/// write so that freeing the containing block cannot race it.
fn notification_word(apu: u32, expected: Option<u64>) -> Option<u64> {
    if apu == 0 { return Some(0); }
    let heap = lock(&HEAP);
    let (&start, &host) = heap.by_apu.range(..=apu).next_back()?;
    let block = heap.blocks.get(&host)?;
    let offset = (apu - start) as usize;
    if !offset.is_multiple_of(4) || offset + 4 > block.size { return None; }
    if let Some(generation) = expected {
        // An intervening free and reallocation may even reuse both addresses.
        if generation != block.generation { return None; }
        // SAFETY: the heap lock protects this aligned live word until the write.
        unsafe { ((host + offset) as *mut u32).write_volatile(1) };
    }
    Some(block.generation)
}

/// Says `what` once for each `key` (the command, or the command past 64).
fn said(key: u32, what: &'static str) {
    static SEEN: Mutex<u128> = Mutex::new(0);
    let Some(bit) = 1u128.checked_shl(key) else { return };
    let mut seen = lock(&SEEN);
    if *seen & bit == 0 {
        *seen |= bit;
        tracing::debug!(command = key & 31, "audio coprocessor: {what}");
    }
}

/// Only accepted commands may issue completion messages or notifications.
extern "system" fn submit(
    this: *mut Acp,
    command: u32,
    id: u64,
    _frame: u32,
    data: *const c_void,
    notification: u32,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    let mut state = state(this);
    if !state.connected { return E_FAIL; }
    said(command, "first command of this kind");
    if !matches!(command, REGISTER_MESSAGES | UNREGISTER_MESSAGES | ENABLE_XMA | DISABLE_XMA
        | ENABLE_XMAS | DISABLE_XMAS | ADVANCE_XMA_READ) {
        tracing::warn!(command, "audio coprocessor: a command that is not implemented is refused");
        return super::xasync::E_NOTIMPL;
    }
    if data.is_null() { return E_INVALIDARG; }
    // A word outside the heap is never written. The command is still carried out: the title gets
    // its message, and only the word it named stays as it is.
    let owner = notification_word(notification, None);
    if owner.is_none() { said(64 + (command & 31), "a notification word outside the heap is left out"); }
    let word = |at: usize| -> Option<u32> {
        // SAFETY: the command's data starts with these u32 fields.
        (!data.is_null()).then(|| unsafe { data.cast::<u32>().add(at).read_unaligned() })
    };
    match command {
        REGISTER_MESSAGES => state.mask |= word(0).unwrap_or(0),
        UNREGISTER_MESSAGES => state.mask &= !word(0).unwrap_or(0),
        _ if xma_command(command, word) => {}
        // No such voice, or no voices yet: nothing to do, and done.
        _ => said(96 + (command & 31), "a command for a voice that is not there"),
    }
    if let Some(owner) = owner { notification_word(notification, Some(owner)); }
    if id != 0 {
        let mut done = [0u8; 16];
        done[..4].copy_from_slice(&command.to_le_bytes());
        done[4..12].copy_from_slice(&id.to_le_bytes());
        done[12..].copy_from_slice(&state.frame().to_le_bytes());
        state.post(COMMAND_COMPLETED, &done);
    }

    S_OK
}

extern "system" fn pop_message(this: *mut Acp, out: *mut Message) -> bool {
    if this.is_null() || out.is_null() { return false; }
    let Some(message) = state(this).messages.pop_front() else {
        return false;
    };
    if !out.is_null() {
        // SAFETY: the title passes room for one message.
        unsafe { out.write_unaligned(message) };
    }
    true
}

extern "system" fn message_count(this: *mut Acp) -> u32 {
    if this.is_null() { return 0; }
    state(this).messages.len() as u32
}

extern "system" fn release(this: *mut Acp) {
    if this.is_null() { return; }
    // SAFETY: made by `AcpHalCreate` with `Box::into_raw`; released once.
    drop(unsafe { Box::from_raw(this) });
}

pub extern "system" fn AcpHalCreate(out: *mut *mut Acp) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let acp = Box::new(Acp {
        vtable: &ACP_METHODS,
        state: Mutex::new(State {
            connected: false,
            mask: 0,
            messages: VecDeque::new(),
            capacity: 0,
            dropped: 0,
            since: Instant::now(),
        }),
    });
    // SAFETY: checked non-null.
    unsafe { out.write(Box::into_raw(acp)) };
    S_OK
}

pub(crate) fn module() -> HleModule {
    HleModule {
        name: "audio",
        dlls: &["acphal.dll"],
        exports: vec![
            hle_export!(AcpHalAllocateShapeContexts),
            hle_export!(AcpHalReleaseShapeContexts),
            hle_export!(AcpHalCreate),
            hle_export!(ApuAlloc),
            hle_export!(ApuCreateHeap),
            hle_export!(ApuFree),
            hle_export!(ApuIsVirtualAddressValid),
            hle_export!(ApuMapApuAddress),
            hle_export!(ApuMapVirtualAddress),
        ],
    }
}

#[cfg(test)]
mod command_tests {
    use super::*;
    use std::ptr::{null, null_mut};

    #[test]
    fn wrong_order_and_unsupported_commands_never_complete() {
        let mut acp = null_mut();
        assert_eq!(AcpHalCreate(&mut acp), S_OK);
        let mask = COMMAND_COMPLETED | DISCONNECTED;
        let data = std::ptr::from_ref(&mask).cast();
        assert_eq!(submit(acp, REGISTER_MESSAGES, 9, 0, data, 0), E_FAIL);
        assert_eq!(connect(acp, 0, 8), E_INVALIDARG);
        assert_eq!(connect(acp, 4, u32::MAX), E_OUTOFMEMORY);
        assert_eq!(connect(acp, 4, 2), S_OK);
        assert_eq!(connect(acp, 4, 2), E_FAIL);
        assert_eq!(submit(acp, REGISTER_MESSAGES, 9, 0, null(), 0), E_INVALIDARG);
        assert_eq!(submit(acp, REGISTER_MESSAGES, 9, 0, data, 0), S_OK);
        for command in [LOAD_FLOWGRAPH, u32::MAX] {
            assert_eq!(submit(acp, command, 11, 0, data, 0), super::super::xasync::E_NOTIMPL);
        }
        assert!(!pop_message(acp, null_mut()));
        assert_eq!(message_count(acp), 1);
        assert_eq!(disconnect(acp), S_OK);
        assert_eq!(disconnect(acp), E_FAIL);
        assert_eq!(message_count(acp), 2);
        release(acp);
    }

    #[test]
    fn a_command_with_nothing_to_do_still_completes() {
        let mut acp = null_mut();
        assert_eq!(AcpHalCreate(&mut acp), S_OK);
        assert_eq!(connect(acp, 4, 8), S_OK);
        let mask = COMMAND_COMPLETED;
        assert_eq!(submit(acp, REGISTER_MESSAGES, 0, 0, std::ptr::from_ref(&mask).cast(), 0), S_OK);
        // A voice that cannot be, and a notification word outside the heap.
        let voice = [u32::MAX, 0];
        for (id, word) in [(1, 0), (2, 3)] {
            assert_eq!(submit(acp, DISABLE_XMA, id, 0, voice.as_ptr().cast(), word), S_OK);
            assert_eq!(message_count(acp), id as u32);
        }
        release(acp);
    }

    #[test]
    fn notification_needs_four_aligned_live_bytes() {
        let (ptr, apu) = heap_alloc(6, 16).unwrap();
        let owner = notification_word(apu, None).unwrap();
        assert_eq!(notification_word(apu, Some(owner + 1)), None);
        assert_eq!(notification_word(apu, Some(owner)), Some(owner));
        assert!(notification_word(apu + 1, None).is_none());
        assert!(notification_word(apu + 4, None).is_none());
        heap_free(ptr);
    }
}
