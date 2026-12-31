//! geneva (27 Dec 2026): small pieces of the card's memory for the processor, without a wait for the card: a copy into
//! memory the processor reads through its caches, and behind it the letter's number, which says that all of it is there.
//! It is read some frames later; a letter nobody read in time is written over by a later one.

use std::sync::atomic::{AtomicU32, Ordering::Acquire, Ordering::Relaxed, fence};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::Interface;

pub(crate) struct Mail {
    buffer: ID3D12Resource,
    at: u64,
    words: *const AtomicU32,
    /// Words a letter has room for, before its number, and letters there are places for.
    room: usize,
    letters: u32,
    sent: AtomicU32,
}

// SAFETY: D3D12 objects are free-threaded; the words are read as atomics and live as long as the buffer.
unsafe impl Send for Mail {}
// SAFETY: as above.
unsafe impl Sync for Mail {}

impl Mail {
    pub fn new(device: &ID3D12Device, room: usize, letters: u32) -> windows::core::Result<Mail> {
        // (As `crate::marks` has it.)
        let heap = D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_CUSTOM,
            CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_WRITE_BACK,
            MemoryPoolPreference: D3D12_MEMORY_POOL_L0,
            ..Default::default()
        };
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: (room as u64 + 1) * 4 * u64::from(letters),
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
        unsafe {
            device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COPY_DEST, None, &mut made)?;
            let buffer = made.ok_or_else(windows::core::Error::empty)?;
            buffer.Map(0, None, Some(&mut words))?;
            Ok(Mail { at: buffer.GetGPUVirtualAddress(), buffer, words: words.cast_const().cast(), room, letters, sent: AtomicU32::new(0) })
        }
    }

    /// Records into `list` the copy of `words` words of `from`, `offset` bytes in, which the caller has made ready to be
    /// copied from; the number of the letter. `None`: more than a letter holds, or a list that writes no word behind a copy.
    pub fn send(&self, list: &ID3D12GraphicsCommandList, from: &ID3D12Resource, offset: u64, words: usize) -> Option<u32> {
        let list2 = list.cast::<ID3D12GraphicsCommandList2>().ok().filter(|_| words <= self.room)?;
        let number = self.sent.fetch_add(1, Relaxed).wrapping_add(1);
        let place = self.place(number) as u64 * 4;
        let done = D3D12_WRITEBUFFERIMMEDIATE_PARAMETER { Dest: self.at + place + self.room as u64 * 4, Value: number };
        let mode = D3D12_WRITEBUFFERIMMEDIATE_MODE_MARKER_OUT;
        // SAFETY: an open list; a place of ours, in a buffer that lives as long as the process.
        unsafe {
            list.CopyBufferRegion(&self.buffer, place, from, offset, words as u64 * 4);
            list2.WriteBufferImmediate(1, &raw const done, Some(&raw const mode));
        }
        Some(number)
    }

    /// The first word of a letter's place.
    fn place(&self, number: u32) -> usize {
        (number % self.letters) as usize * (self.room + 1)
    }

    /// The first `words` words of letter `number`; `None`: not there yet, or another has its place by now.
    pub fn read(&self, number: u32, words: usize) -> Option<Vec<u32>> {
        assert!(words <= self.room);
        let place = self.place(number);
        // SAFETY: inside the mapped buffer.
        let word = |k: usize| unsafe { &*self.words.add(place + k) }.load(Relaxed);
        if word(self.room) != number {
            return None;
        }
        fence(Acquire);
        let all = (0..words).map(word).collect();
        fence(Acquire);
        (word(self.room) == number).then_some(all)
    }
}
