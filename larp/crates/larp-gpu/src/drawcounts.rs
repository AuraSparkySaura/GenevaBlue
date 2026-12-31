//! geneva (25 Dec 2026): which draws of a frame written out (`crate::frameout`) are seen, and what a draw is made of: the
//! places each lit, and for one in [`EACH`] its vertices, triangles and pixels, counted by the card. What stands behind other
//! things, out of the picture or turned away costs its vertices all the same, and no timing says how much of a frame that is.
//!
//! `frame-<n>.draws`, beside the frame's tape: [`WORDS`] for every draw and execution of records in the tapes sent to the
//! drawing queue, in their order; all ones where one was not counted.
//!
//! A count makes the card wait for what is drawn before it, so the frames written out alone have them; and it takes
//! memory of the list it is in, of which that has so much to spare ([`A_LIST`], [`WEIGHED_A_LIST`]).

use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

/// Draws of a frame whose lit places are counted, and those weighed.
const MOST: u32 = 8192;
const WEIGHED: u32 = 1024;
/// The same of one list of the card's. A quarter of what the list's allocator was grown to is free (32 KiB of commands,
/// `crate::onelist`'s `most`); the lit places take two commands of 48 bytes at the most, a weighing some 900 bytes.
const A_LIST: u32 = 128;
const WEIGHED_A_LIST: u32 = 16;
/// One draw in so many is weighed, others in each frame.
const EACH: u32 = 8;
/// Pictures shown before the counts are read: the card is done with the frame by then.
const LATER: u32 = 12;
const NOT_COUNTED: u64 = u64::MAX;

/// The words of a draw: places lit; vertices asked for, vertices run, triangles, triangles left after clipping, pixels run.
pub(crate) const WORDS: usize = 6;
/// The last five in `D3D12_QUERY_DATA_PIPELINE_STATISTICS`, of [`FIELDS`] words.
const OF: [usize; WORDS - 1] = [0, 2, 5, 6, 7];
const FIELDS: usize = 11;

/// The places of a draw's counts, where it has them.
#[derive(Clone, Copy, Default)]
pub(crate) struct Place {
    lit: Option<u32>,
    weight: Option<u32>,
}

struct Frame {
    lit: ID3D12QueryHeap,
    weights: ID3D12QueryHeap,
    /// A word for each of `lit`, then [`FIELDS`] for each of `weights`.
    back: ID3D12Resource,
    /// `back`, mapped.
    at: *const u64,
    draws: Vec<Place>,
    used: Used,
    /// Which frame it was, once all of it is sent, and the pictures shown since.
    number: u32,
    since: u32,
}

/// How many counts of each kind are in use.
#[derive(Clone, Copy, Default)]
struct Used {
    lit: u32,
    weights: u32,
}

// SAFETY: the pointer is into a mapped read-back buffer the struct owns.
unsafe impl Send for Frame {}

/// The frame being sent, between two of its lists; and those whose counts are not read yet.
static OPEN: Mutex<Option<Frame>> = Mutex::new(None);
static SENT: Mutex<Vec<Frame>> = Mutex::new(Vec::new());
/// Frames counted so far.
static FRAMES: AtomicU32 = AtomicU32::new(0);

fn made(device: &ID3D12Device) -> Option<Frame> {
    let heap = |kind, n| {
        let mut heap: Option<ID3D12QueryHeap> = None;
        // SAFETY: plain object creation.
        unsafe { device.CreateQueryHeap(&D3D12_QUERY_HEAP_DESC { Type: kind, Count: n, NodeMask: 0 }, &mut heap) }.ok()?;
        heap
    };
    let mut back: Option<ID3D12Resource> = None;
    let mut at = std::ptr::null_mut();
    let readback = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_READBACK, ..Default::default() };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: u64::from(MOST) * 8 + u64::from(WEIGHED) * FIELDS as u64 * 8,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        ..Default::default()
    };
    // SAFETY: plain object creation; a read-back buffer may stay mapped.
    unsafe {
        device
            .CreateCommittedResource(&readback, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COPY_DEST, None, &mut back)
            .ok()?;
        back.as_ref()?.Map(0, None, Some(&mut at)).ok()?;
    }
    Some(Frame {
        lit: heap(D3D12_QUERY_HEAP_TYPE_OCCLUSION, MOST)?,
        weights: heap(D3D12_QUERY_HEAP_TYPE_PIPELINE_STATISTICS, WEIGHED)?,
        back: back?,
        at: at.cast(),
        draws: Vec::with_capacity(MOST as usize),
        used: Used::default(),
        number: FRAMES.fetch_add(1, Relaxed),
        since: 0,
    })
}

/// The counts of one list of the card's, while it is recorded.
pub(crate) struct Tally {
    frame: Frame,
    list: ID3D12GraphicsCommandList,
    /// The frame's counts ahead of this list's.
    first: Used,
    /// Counts of the title's own that are open: one of ours does not go inside one.
    others: i32,
}

impl Tally {
    /// For `list`, open, the next of the frame. (Under the submission lock: one list at a time.)
    pub(crate) fn open(device: &ID3D12Device, list: &ID3D12GraphicsCommandList) -> Option<Self> {
        let kept = OPEN.lock().unwrap_or_else(|e| e.into_inner()).take();
        let frame = kept.or_else(|| made(device))?;
        Some(Self { first: frame.used, list: list.clone(), others: 0, frame })
    }

    /// Ahead of a draw: the places of its counts, for [`Tally::end`].
    pub(crate) fn begin(&mut self) -> Place {
        let f = &mut self.frame;
        let mut place = Place::default();
        if self.others == 0 {
            let turn = f.draws.len() as u32 + f.number * 3;
            if turn % EACH == 0 && f.used.weights < WEIGHED && f.used.weights - self.first.weights < WEIGHED_A_LIST {
                place.weight = Some(f.used.weights);
                f.used.weights += 1;
            }
            if f.used.lit < MOST && f.used.lit - self.first.lit < A_LIST {
                place.lit = Some(f.used.lit);
                f.used.lit += 1;
            }
        }
        f.draws.push(place);
        // SAFETY: an open list and heaps of ours, kept until long after the list has run.
        unsafe {
            if let Some(i) = place.weight {
                self.list.BeginQuery(&f.weights, D3D12_QUERY_TYPE_PIPELINE_STATISTICS, i);
            }
            if let Some(i) = place.lit {
                self.list.BeginQuery(&f.lit, D3D12_QUERY_TYPE_OCCLUSION, i);
            }
        }
        place
    }

    pub(crate) fn end(&self, place: Place) {
        // SAFETY: as at [`Tally::begin`], which began these.
        unsafe {
            if let Some(i) = place.lit {
                self.list.EndQuery(&self.frame.lit, D3D12_QUERY_TYPE_OCCLUSION, i);
            }
            if let Some(i) = place.weight {
                self.list.EndQuery(&self.frame.weights, D3D12_QUERY_TYPE_PIPELINE_STATISTICS, i);
            }
        }
    }

    /// The title begins a count of its own (1), or ends one (-1).
    pub(crate) fn other(&mut self, by: i32) {
        self.others += by;
    }

    /// Behind the list's last command.
    pub(crate) fn close(self) {
        let (f, first) = (&self.frame, self.first);
        let (lit, weights) = (f.used.lit - first.lit, f.used.weights - first.weights);
        // SAFETY: an open list; the counts begun and ended in it; a buffer with room for each.
        unsafe {
            if lit > 0 {
                self.list.ResolveQueryData(&f.lit, D3D12_QUERY_TYPE_OCCLUSION, first.lit, lit, &f.back, u64::from(first.lit) * 8);
            }
            if weights > 0 {
                let at = (u64::from(MOST) + u64::from(first.weights) * FIELDS as u64) * 8;
                self.list.ResolveQueryData(&f.weights, D3D12_QUERY_TYPE_PIPELINE_STATISTICS, first.weights, weights, &f.back, at);
            }
        }
        *OPEN.lock().unwrap_or_else(|e| e.into_inner()) = Some(self.frame);
    }
}

/// The counts, draw by draw. (The card is done with the frame.)
fn counts(f: &Frame) -> Vec<[u64; WORDS]> {
    // SAFETY: the mapped buffer, which has a word at each of these places.
    let read = |at: usize| unsafe { f.at.add(at).read_volatile() };
    f.draws
        .iter()
        .map(|place| {
            let mut words = [NOT_COUNTED; WORDS];
            if let Some(i) = place.lit {
                words[0] = read(i as usize);
            }
            if let Some(i) = place.weight {
                OF.iter().zip(&mut words[1..]).for_each(|(field, w)| *w = read(MOST as usize + i as usize * FIELDS + field));
            }
            words
        })
        .collect()
}

/// All of the frame is sent: it is number `number` of those written out.
pub(crate) fn sent(number: u32) {
    let whole = OPEN.lock().unwrap_or_else(|e| e.into_inner()).take();
    if let Some(mut frame) = whole {
        frame.number = number;
        SENT.lock().unwrap_or_else(|e| e.into_inner()).push(frame);
    }
}

/// At each picture shown: the counts of a frame long done are written out.
pub(crate) fn shown() {
    let mut sent = SENT.lock().unwrap_or_else(|e| e.into_inner());
    if sent.is_empty() {
        return;
    }
    sent.iter_mut().for_each(|f| f.since += 1);
    if sent[0].since < LATER {
        return;
    }
    let done = sent.remove(0);
    drop(sent);
    let _ = std::thread::Builder::new().name("draw counts".to_owned()).spawn(move || {
        let Some(folder) = crate::frameout::folder() else { return };
        let counts = counts(&done);
        let bytes: Vec<u8> = counts.iter().flatten().flat_map(|w| w.to_le_bytes()).collect();
        let unseen = counts.iter().filter(|c| c[0] == 0).count();
        match std::fs::write(folder.join(format!("frame-{}.draws", done.number)), bytes) {
            Ok(()) => tracing::info!(
                number = done.number,
                draws = counts.len(),
                counted = done.used.lit,
                unseen,
                weighed = done.used.weights,
                "which draws of a written frame were seen (drawcounts)"
            ),
            Err(e) => tracing::warn!(error = %e, "the draws' counts of a written frame could not be written out"),
        }
    });
}

/// What the frame open now has counted, and nothing of it kept (tests).
#[cfg(test)]
pub(crate) fn taken() -> Vec<[u64; WORDS]> {
    OPEN.lock().unwrap_or_else(|e| e.into_inner()).take().map(|f| counts(&f)).unwrap_or_default()
}

#[cfg(test)]
pub(crate) const NONE: u64 = NOT_COUNTED;
