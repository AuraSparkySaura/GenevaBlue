//! geneva (24 Dec 2026): where the card stood when it was lost (`list_marks = 1`; off when not set).
//!
//! A page fault says an address and no list. With this every list of the layer's writes its number as the card takes it
//! up and again at its end, into memory of the processor's, readable with the device gone too. The report of a lost card then says of each list in the air whether
//! the card had begun it and whether it had come to its end. Two writes of four bytes a list, some 400 a frame; neither
//! waits for the work around it, so the draws of a list that has ended may still run.

use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::Interface;

/// Lists that have a place of their own at once: some ten frames' worth.
const PLACES: u32 = 4096;

/// The memory the card writes to: for each place the number of the list begun last and of the list ended last.
struct Board {
    _buffer: ID3D12Resource,
    at: u64,
    words: *const AtomicU32,
}

// SAFETY: D3D12 objects are free-threaded; the words are read as atomics and live as long as the buffer.
unsafe impl Send for Board {}
unsafe impl Sync for Board {}

impl Board {
    fn new(device: &ID3D12Device) -> windows::core::Result<Board> {
        let heap = D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_CUSTOM,
            CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_WRITE_BACK,
            MemoryPoolPreference: D3D12_MEMORY_POOL_L0,
            ..Default::default()
        };
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: u64::from(PLACES) * 8,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            ..Default::default()
        };
        let mut made: Option<ID3D12Resource> = None;
        let mut words = std::ptr::null_mut();
        // SAFETY: a plain buffer, mapped as long as it lives.
        let at = unsafe {
            device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COPY_DEST, None, &mut made)?;
            let buffer = made.as_ref().ok_or_else(windows::core::Error::empty)?;
            buffer.Map(0, None, Some(&mut words))?;
            buffer.GetGPUVirtualAddress()
        };
        let _buffer = made.ok_or_else(windows::core::Error::empty)?;
        Ok(Board { _buffer, at, words: words.cast_const().cast() })
    }

    /// Records into `list` the write of `number` to its place, as begun or as ended.
    fn write(&self, list: &ID3D12GraphicsCommandList, number: u32, ended: bool) {
        let Ok(list) = list.cast::<ID3D12GraphicsCommandList2>() else { return };
        let to = D3D12_WRITEBUFFERIMMEDIATE_PARAMETER {
            Dest: self.at + u64::from(number % PLACES) * 8 + if ended { 4 } else { 0 },
            Value: number,
        };
        let mode = D3D12_WRITEBUFFERIMMEDIATE_MODE_MARKER_IN;
        // SAFETY: an open list; memory of ours that lives as long as the process.
        unsafe { list.WriteBufferImmediate(1, &raw const to, Some(&raw const mode)) };
    }

    fn state(&self, number: u32) -> State {
        // SAFETY: inside the mapped buffer.
        let word = |k: u32| unsafe { &*self.words.add((number % PLACES * 2 + k) as usize) }.load(Relaxed);
        State::of(number, word(0), word(1))
    }
}

/// What [`state`] says of a list that has ended.
pub(crate) const ENDED: &str = ", ended";

/// How far the card came with a list.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum State {
    Waits,
    Begun,
    Ended,
    /// A later list has its place.
    Gone,
}

impl State {
    fn of(number: u32, begun: u32, ended: u32) -> State {
        if begun == number {
            if ended == number { State::Ended } else { State::Begun }
        } else if begun > number {
            State::Gone
        } else {
            State::Waits
        }
    }

    fn text(self) -> &'static str {
        match self {
            State::Waits => ", not begun by the card",
            State::Begun => ", THE CARD WAS IN IT",
            State::Ended => ENDED,
            State::Gone => "",
        }
    }
}

fn board() -> Option<&'static Board> {
    static BOARD: OnceLock<Option<Board>> = OnceLock::new();
    BOARD
        .get_or_init(|| {
            if !larp_core::config::active().list_marks.unwrap_or(false) {
                return None;
            }
            let board = Board::new(&crate::host::host()?.device);
            match &board {
                Ok(_) => tracing::info!("each list says where the card is with it (list_marks)"),
                Err(e) => tracing::warn!(error = %e, "no memory for the lists to say where the card is (list_marks)"),
            }
            board.ok()
        })
        .as_ref()
}

/// The number of the next list, and what has each place: a list's number and what it is.
static NEXT: AtomicU32 = AtomicU32::new(1);
static WHAT: Mutex<Vec<(u32, &'static str)>> = Mutex::new(Vec::new());

/// `list` was opened: its number, 0 for none (a list of a copy queue takes no such write).
pub(crate) fn opened(list: &ID3D12GraphicsCommandList, what: &'static str) -> u32 {
    let Some(board) = board() else { return 0 };
    // SAFETY: a plain query.
    if unsafe { list.GetType() } == D3D12_COMMAND_LIST_TYPE_COPY {
        return 0;
    }
    let number = NEXT.fetch_add(1, Relaxed);
    {
        let mut all = WHAT.lock().unwrap_or_else(|e| e.into_inner());
        all.resize(PLACES as usize, (0, ""));
        all[(number % PLACES) as usize] = (number, what);
    }
    board.write(list, number, false);
    number
}

/// The list with `number` is about to be closed.
pub(crate) fn closes(list: &ID3D12GraphicsCommandList, number: u32) {
    if number != 0 && let Some(board) = board() {
        board.write(list, number, true);
    }
}

thread_local! {
    /// The layer's own lists open on this thread, with their numbers.
    static OWN: std::cell::RefCell<Vec<(usize, u32)>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// [`opened`] for a list of the layer's own, closed on the same thread.
pub(crate) fn own_opened(list: &ID3D12GraphicsCommandList, what: &'static str) {
    let number = opened(list, what);
    if number != 0 {
        OWN.with_borrow_mut(|own| {
            let at = list.as_raw() as usize;
            own.retain(|o| o.0 != at);
            own.push((at, number));
        });
    }
}

pub(crate) fn own_closes(list: &ID3D12GraphicsCommandList) {
    let at = list.as_raw() as usize;
    let number = OWN.with_borrow_mut(|own| own.iter().position(|o| o.0 == at).map(|i| own.swap_remove(i).1));
    closes(list, number.unwrap_or(0));
}

/// For the report of a lost card: how far it came with the list of `number`.
pub(crate) fn state(number: u32) -> &'static str {
    match board() {
        Some(board) if number != 0 => board.state(number).text(),
        _ => "",
    }
}

/// For the same report: the lists the card had begun and not ended, the layer's own short ones too, and those it
/// ended last.
pub(crate) fn stood() -> String {
    let Some(board) = board() else { return String::new() };
    let all = WHAT.lock().unwrap_or_else(|e| e.into_inner());
    let (mut begun, mut ended) = (Vec::new(), Vec::new());
    for &(number, what) in all.iter().filter(|(number, _)| *number != 0) {
        match board.state(number) {
            State::Begun => begun.push((number, what)),
            State::Ended => ended.push((number, what)),
            State::Waits | State::Gone => {}
        }
    }
    begun.sort_unstable();
    ended.sort_unstable();
    let last = ended.split_off(ended.len().saturating_sub(4));
    format!("the card had begun and not ended {begun:?}; it ended last {last:?}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_place_says_how_far_its_list_came() {
        assert_eq!(State::of(7, 0, 0), State::Waits);
        assert_eq!(State::of(7, 7, 0), State::Begun);
        assert_eq!(State::of(7, 7, 7), State::Ended);
        // The place's list before: ended, or never come to its end.
        let next = 7 + PLACES;
        assert_eq!((State::of(next, 7, 7), State::of(next, 7, 0)), (State::Waits, State::Waits));
        assert_eq!((State::of(next, next, 7), State::of(7, next, 7)), (State::Begun, State::Gone));
    }

    /// On the card, on both kinds of queue.
    #[test]
    #[ignore = "needs a graphics card"]
    fn the_card_writes_where_it_is() {
        use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
        // SAFETY: plain object creation and lists of nothing but the two writes.
        unsafe {
            let mut device: Option<ID3D12Device> = None;
            D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut device).unwrap();
            let device = device.unwrap();
            let board = Board::new(&device).unwrap();
            let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
            for (n, kind) in [(1, D3D12_COMMAND_LIST_TYPE_DIRECT), (2, D3D12_COMMAND_LIST_TYPE_COMPUTE)] {
                let queue: ID3D12CommandQueue =
                    device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: kind, ..Default::default() }).unwrap();
                let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(kind).unwrap();
                let list: ID3D12GraphicsCommandList = device.CreateCommandList(0, kind, &allocator, None).unwrap();
                let number = n + PLACES * 3;
                assert_eq!(board.state(number), State::Waits);
                board.write(&list, number, false);
                board.write(&list, number, true);
                list.Close().unwrap();
                assert_eq!(board.state(number), State::Waits, "nothing is written before it runs");
                queue.ExecuteCommandLists(&[Some(list.cast().unwrap())]);
                queue.Signal(&fence, u64::from(n)).unwrap();
                let begin = std::time::Instant::now();
                while fence.GetCompletedValue() < u64::from(n) {
                    assert!(begin.elapsed().as_secs() < 10);
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
                device.GetDeviceRemovedReason().unwrap();
                assert_eq!(board.state(number), State::Ended);
            }
        }
    }
}
