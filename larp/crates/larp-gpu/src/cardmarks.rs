//! geneva (23 Dec 2026): `card_marks = 1`: when each stretch of work ran on the card, by the card's own
//! clock, written to `card-marks.tsv` in the run's folder.
//!
//! The other reports of [`crate::cardzones`] add stretches up. This keeps them apart, so that what is
//! watched from outside with the card's clock beside it (the driver's own counters: how busy the shading
//! units are and what they wait for) can be laid over the title's phases and programs afterwards.
//!
//! Lines, their parts between tabs:
//! - `H`, ticks of the card's clock a second;
//! - `N`, a number, the phase (`-`: none named), the name: before the number is used;
//! - `L`, the host queue, the tick a list began at, its stretches one behind the other as `number:ticks`;
//! - `F`, the card's clock and ours (microseconds since 1970) at a frame presented.
//!
//! The lists land on a thread others wait for: the lines are made there and written by a thread of their
//! own, a frame at a time.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::io::Write as _;
use std::sync::mpsc::{Sender, channel};
use std::sync::{LazyLock, Mutex};

/// A stretch: the phase it ran under and what ran.
pub(crate) type Stretch<'a> = (Option<&'static str>, &'a str);

/// The numbers names were given.
#[derive(Default)]
struct Names(HashMap<(Option<&'static str>, String), u32>);

impl Names {
    /// The number of `of`, and its line in `out` if it is new.
    fn number(&mut self, of: Stretch<'_>, out: &mut String) -> u32 {
        // (Looked up by a key of its own: a name is some 60 bytes and there are 3,000 a frame.)
        let key = (of.0, of.1.to_owned());
        if let Some(n) = self.0.get(&key) {
            return *n;
        }
        let n = self.0.len() as u32;
        let _ = writeln!(out, "N\t{n}\t{}\t{}", of.0.unwrap_or("-"), of.1.replace(['\t', '\n'], " "));
        self.0.insert(key, n);
        n
    }
}

/// A list's line: `stamps` holds one tick for the start of each of `marks` and one for the end of the last.
fn line<'a>(queue: usize, marks: impl Iterator<Item = Stretch<'a>>, stamps: &[u64], names: &mut Names) -> String {
    let mut out = String::new();
    let mut row = format!("L\t{queue}\t{}", stamps.first().copied().unwrap_or(0));
    for (of, pair) in marks.zip(stamps.windows(2)) {
        let n = names.number(of, &mut out);
        let _ = write!(row, "\t{n}:{}", pair[1].saturating_sub(pair[0]));
    }
    out + &row + "\n"
}

/// The run's folder is where the journal of its compiles is.
fn open() -> Option<Sender<String>> {
    let config = larp_core::config::active();
    if !config.card_marks.unwrap_or(false) {
        return None;
    }
    let path = config.compile_journal.as_ref()?.parent()?.join("card-marks.tsv");
    let file = std::fs::File::create(&path)
        .inspect_err(|e| tracing::warn!(error = %e, path = %path.display(), "card.marks: not written"))
        .ok()?;
    let (to, from) = channel::<String>();
    let writer = move || {
        let mut file = std::io::BufWriter::with_capacity(1 << 20, file);
        for text in from {
            let frame = text.starts_with('F');
            if file.write_all(text.as_bytes()).is_err() || (frame && file.flush().is_err()) {
                return;
            }
        }
    };
    std::thread::Builder::new().name("card marks".to_owned()).spawn(writer).ok()?;
    if let Some((_, hz)) = crate::host::host().and_then(|h| h.queue_clock(0)) {
        let _ = to.send(format!("H\t{hz}\n"));
    }
    tracing::info!(path = %path.display(), "card.marks: when each stretch ran on the card (card_marks)");
    Some(to)
}

static TO: LazyLock<Option<Sender<String>>> = LazyLock::new(open);

/// A list host queue `queue` has run: its stretches and their ticks.
pub(crate) fn landed<'a>(queue: usize, marks: impl Iterator<Item = Stretch<'a>>, stamps: &[u64]) {
    static NAMES: LazyLock<Mutex<Names>> = LazyLock::new(Mutex::default);
    let Some(to) = &*TO else { return };
    if stamps.first().is_none_or(|t| *t == 0) {
        return;
    }
    let mut names = NAMES.lock().unwrap_or_else(|e| e.into_inner());
    // (Sent under the lock: a name's line goes ahead of every use of its number.)
    let _ = to.send(line(queue, marks, stamps, &mut names));
}

/// At each frame presented.
pub(crate) fn frame() {
    let Some(to) = &*TO else { return };
    let Some((card, _)) = crate::host::host().and_then(|h| h.queue_clock(0)) else { return };
    let ours = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |t| t.as_micros());
    let _ = to.send(format!("F\t{card}\t{ours}\n"));
}

/// A picture was shown just now, `held` after the card was done with it (`crate::pacer`).
pub(crate) fn shown(held: std::time::Duration) {
    let Some(to) = &*TO else { return };
    let ours = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |t| t.as_micros());
    let _ = to.send(format!("S\t{ours}\t{}\n", held.as_micros()));
}

#[test]
fn a_name_is_written_once_and_a_list_holds_every_stretch() {
    let mut names = Names::default();
    let marks = [(Some("phase 1: light"), "compute a"), (None, "layer:\tcopy"), (Some("phase 1: light"), "compute a")];
    assert_eq!(
        line(0, marks.into_iter(), &[100, 130, 131, 131], &mut names),
        "N\t0\tphase 1: light\tcompute a\nN\t1\t-\tlayer: copy\nL\t0\t100\t0:30\t1:1\t0:0\n"
    );
    // The same words under another phase are another name; a clock that stepped back gives no time.
    let marks = [(None, "compute a"), (Some("phase 1: light"), "compute a")];
    assert_eq!(line(1, marks.into_iter(), &[9, 12, 5], &mut names), "N\t2\t-\tcompute a\nL\t1\t9\t2:3\t0:0\n");
}
