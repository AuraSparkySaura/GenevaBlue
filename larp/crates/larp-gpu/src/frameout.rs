//! geneva (25 Dec 2026): whole frames of commands, written out to be read offline (`frames_out`): what `crate::onelist`
//! keeps of every list, the title's and ours, in the order they are sent, each work's program beside it. What stands
//! between two waits, and what a wait stands between, is seen in no timing.
//!
//! `frame-<n>.tape` in the run's folder: the tapes' words (`crate::onelist`'s `op`), ahead of each list one of
//! [`LIST`]'s; `frame-<n>.tsv` beside it: the notes' names by number (`N`) and what each picture and buffer is (`R`).
//! Beside the frames taken by the clock, one is taken whenever a file named `frame-now` is put into that folder: for
//! what is in no frame of a run's first minutes (lamps at night, a phone in the hand).

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU8, Ordering::Relaxed};
use std::time::{Duration, Instant};

use windows::Win32::Graphics::Direct3D12::*;
use windows::core::Interface;

/// Ahead of a list's words: this, its kind (0 a tape, 1 one of Direct3D's own, which has none) and queue, and in the next
/// word how many follow. Bit 63 of the first says a send begins.
const LIST: u64 = 0xFE;

/// Between two frames written, and the words of a frame of the world (its menus and loading are not wanted).
const APART: Duration = Duration::from_secs(40);
const WORLD: usize = 60_000;

/// 0: nothing to do; [`NOTING`]: the lists being recorded take notes; [`TAKING`]: the sends of this frame are taken too.
static AT: AtomicU8 = AtomicU8::new(0);
const NOTING: u8 = 1;
const TAKING: u8 = 2;

#[derive(Default)]
struct Out {
    /// Frames written.
    done: u32,
    last: Option<Instant>,
    /// When the folder was looked at for `frame-now`.
    looked: Option<Instant>,
    /// Frames presented since the notes began.
    since: u32,
    names: Vec<String>,
    numbers: HashMap<String, u32>,
    seen: HashMap<usize, String>,
    words: Vec<u64>,
}

static OUT: Mutex<Option<Out>> = Mutex::new(None);

fn with<R>(f: impl FnOnce(&mut Out) -> R) -> R {
    f(OUT.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_default())
}

#[inline(always)]
pub(crate) fn noting() -> bool {
    AT.load(Relaxed) != 0
}

/// Whether the sends of this frame are written out.
pub(crate) fn taking() -> bool {
    AT.load(Relaxed) == TAKING
}

/// Where the frames go: the run's folder.
pub(crate) fn folder() -> Option<&'static std::path::Path> {
    larp_core::config::active().compile_journal.as_ref().and_then(|j| j.parent())
}

/// The number of a note that says `name`.
pub(crate) fn name(name: String) -> u32 {
    with(|o| {
        if let Some(&n) = o.numbers.get(&name) {
            return n;
        }
        let n = o.names.len() as u32;
        o.names.push(name.clone());
        o.numbers.insert(name, n);
        n
    })
}

/// A picture or buffer a call names: what it is, said once.
///
/// # Safety
/// `of` is null or a live resource.
pub(crate) unsafe fn resource(of: *mut c_void) {
    // SAFETY: as the caller says.
    let Some(r) = (unsafe { ID3D12Resource::from_raw_borrowed(&of) }) else { return };
    with(|o| {
        o.seen.entry(of as usize).or_insert_with(|| {
            // SAFETY: plain queries.
            let (d, at) = unsafe { (r.GetDesc(), r.GetGPUVirtualAddress()) };
            format!("{}\t{}x{}x{}\tmips {}\tformat {}\tflags {:#x}\t{at:#x}", d.Dimension.0, d.Width, d.Height, d.DepthOrArraySize, d.MipLevels, d.Format.0, d.Flags.0)
        });
    });
}

/// `lists`, about to be sent to `queue`: the words of each, `None` where it is one of Direct3D's own.
pub(crate) fn send<'a>(queue: usize, lists: impl Iterator<Item = Option<&'a [u64]>>) {
    if AT.load(Relaxed) != TAKING {
        return;
    }
    with(|o| {
        let mut first = 1u64 << 63;
        for list in lists {
            o.words.push(LIST | u64::from(list.is_none()) << 8 | (queue as u64) << 32 | std::mem::take(&mut first));
            let words = list.unwrap_or_default();
            o.words.push(words.len() as u64);
            o.words.extend_from_slice(words);
        }
    });
}

/// At each picture shown; `words` are those of the lists sent since the last.
pub(crate) fn frame(words: usize) {
    let most = larp_core::config::active().frames_out.unwrap_or(0);
    if most == 0 {
        return;
    }
    match AT.load(Relaxed) {
        0 => {
            let begins = with(|o| {
                let now = Instant::now();
                let last = *o.last.get_or_insert(now);
                let looks = o.looked.is_none_or(|t| now.duration_since(t) >= Duration::from_secs(1));
                let asked = looks && {
                    o.looked = Some(now);
                    folder().is_some_and(|f| std::fs::remove_file(f.join("frame-now")).is_ok())
                };
                let begins = asked || o.done < most && words >= WORLD && now.duration_since(last) >= APART;
                o.since = 0;
                begins
            });
            if begins {
                AT.store(NOTING, Relaxed);
            }
        }
        NOTING => {
            // (Lists already recorded have no notes: three frames on, none of those is left to send.)
            if with(|o| {
                o.since += 1;
                o.since >= 3
            }) {
                AT.store(TAKING, Relaxed);
            }
        }
        _ => {
            AT.store(0, Relaxed);
            let (number, words, names, seen) = with(|o| {
                o.done += 1;
                o.last = Some(Instant::now());
                (o.done, std::mem::take(&mut o.words), o.names.clone(), std::mem::take(&mut o.seen))
            });
            crate::drawcounts::sent(number);
            let _ = std::thread::Builder::new().name("frame out".to_owned()).spawn(move || written(number, &words, &names, &seen));
        }
    }
}

fn written(number: u32, words: &[u64], names: &[String], seen: &HashMap<usize, String>) {
    let Some(folder) = folder() else { return };
    let mut text = String::new();
    for (i, name) in names.iter().enumerate() {
        text += &format!("N\t{i}\t{name}\n");
    }
    for (at, what) in seen {
        text += &format!("R\t{at:x}\t{what}\n");
    }
    let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
    let done = std::fs::write(folder.join(format!("frame-{number}.tape")), bytes).and_then(|()| std::fs::write(folder.join(format!("frame-{number}.tsv")), text));
    match done {
        Ok(()) => tracing::info!(number, words = words.len(), names = names.len(), resources = seen.len(), "a frame's commands written out (frames_out)"),
        Err(e) => tracing::warn!(error = %e, "a frame's commands could not be written out (frames_out)"),
    }
}

#[test]
fn a_frame_is_taken_whole_and_only_while_asked() {
    assert_eq!(name("a".to_owned()), name("a".to_owned()));
    assert_ne!(name("a".to_owned()), name("b".to_owned()));
    let words = [7u64, 8, 9];
    let sent = || [Some(&words[..]), None, Some(&words[..1])].into_iter();
    AT.store(NOTING, Relaxed);
    send(0, sent());
    assert!(with(|o| o.words.is_empty()));
    AT.store(TAKING, Relaxed);
    send(1, sent());
    AT.store(0, Relaxed);
    let taken = with(|o| std::mem::take(&mut o.words));
    let of = |kind: u64| LIST | kind << 8 | 1 << 32;
    assert_eq!(taken, [of(0) | 1 << 63, 3, 7, 8, 9, of(1), 0, of(0), 1, 7]);
}
