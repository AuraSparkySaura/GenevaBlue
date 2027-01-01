//! geneva (26 Dec 2026), `note_values = <file>`: numbers of the title's that a compute job is about to read, put into the
//! log when they change. The haze under water comes and goes with the camera standing still (seen in play, 25 December),
//! and the code alone does not say which of the numbers behind it moves.
//!
//! A line of the file: `<name> <program> <place> <words>`, a place being `<slot>:<byte of the entry>:<byte>`: the root
//! parameter of a table, where in the table the view stands, and where in what it shows the words begin. Behind them, for a
//! record of a list, `<bytes a record> <place>`: the number at that place says which record, none when it is negative.
//! A line is said when a word of it has moved by more than a twentieth, when its program runs again after half a second
//! without, and when the title wrote the words after they were read here (the card reads them later than that).
//!
//! geneva (27 Dec 2026): what shaders write to memory the card owns never comes to the title's side (the light of the sky,
//! say, reads as naught there): of such words the card makes a copy just ahead of the job, four times a second, which is
//! said some frames later.

use super::*;
use std::sync::{LazyLock, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// The root parameter of a table, the byte of the entry in the table, the byte in what the entry shows.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Place(usize, u64, u64);

fn number(word: &str) -> Option<u64> {
    word.strip_prefix("0x").map_or_else(|| word.parse().ok(), |hex| u64::from_str_radix(hex, 16).ok())
}

impl Place {
    fn read(word: &str) -> Option<Place> {
        let mut parts = word.split(':').map(number);
        let place = Place(usize::try_from(parts.next()??).ok()?, parts.next()??, parts.next()??);
        parts.next().is_none().then_some(place)
    }
}

/// A line of the file.
#[derive(Debug, PartialEq)]
struct Line {
    name: String,
    program: String,
    at: Place,
    words: usize,
    record: Option<(u64, Place)>,
}

impl Line {
    fn read(line: &str) -> Option<Line> {
        let w: Vec<&str> = line.split_whitespace().collect();
        let record = match w.get(4..) {
            Some([bytes, place]) => Some((number(bytes)?, Place::read(place)?)),
            Some([]) => None,
            _ => return None,
        };
        let words = usize::try_from(number(w[3])?).ok().filter(|n| (1..=64).contains(n))?;
        let program = Some(w[1]).filter(|p| p.len() == 16 && p.bytes().all(|b| b.is_ascii_hexdigit()))?;
        Some(Line { name: w[0].to_owned(), program: program.to_owned(), at: Place::read(w[2])?, words, record })
    }

    /// Whether the line is about the pipeline of this name (`[compute 915ed81ea580a276]`).
    fn is_of(&self, pipeline: &str) -> bool {
        pipeline.contains(self.program.as_str())
    }
}

/// What was read last for a line.
struct Seen {
    at: u64,
    words: Vec<u32>,
    said: Vec<u32>,
    ran: Option<Instant>,
    /// Lines that may still be said: forty at once, four more a second.
    left: f32,
    unsaid: u32,
    /// The copy the card was asked for last: when, its number, the address and the count of the words.
    asked: Option<Instant>,
    letter: Option<(u32, u64, usize)>,
}

impl Seen {
    /// The `words` words at `at`, in memory the card owns, as the copy asked for last has them, once; and the next copy
    /// asked for in `list` when it is time.
    fn from_card(&mut self, list: &HostList, at: u64, words: usize, now: Instant) -> Option<Vec<u32>> {
        static MAIL: OnceLock<Option<crate::mail::Mail>> = OnceLock::new();
        let made = || crate::mail::Mail::new(&crate::host::host()?.device, 64, 64).map_err(|e| tracing::warn!("note_values: {e}")).ok();
        let mail = MAIL.get_or_init(made).as_ref()?;
        let there = self.letter.filter(|l| (l.1, l.2) == (at, words)).and_then(|l| mail.read(l.0, words));
        if there.is_some() {
            self.letter = None;
        }
        if self.asked.is_none_or(|t| now - t > Duration::from_millis(250)) {
            use crate::barriers::{Wait, wait};
            self.asked = Some(now);
            self.letter = crate::shadow::find(at, 4 * words as u64).filter(|copy| copy.left(at) >= 4 * words as u64).and_then(|copy| {
                wait(list, Wait::CopyBefore);
                let number = mail.send(list.list(), &copy.buffer, copy.offset(at), words)?;
                // (The job may write them anew.)
                wait(list, Wait::CopyAfter);
                list.hold_copy(&copy, (at, 4 * words as u64));
                Some((number, at, words))
            });
        }
        there
    }
}

impl Default for Seen {
    fn default() -> Seen {
        Seen { at: 0, words: Vec::new(), said: Vec::new(), ran: None, left: 40.0, unsaid: 0, asked: None, letter: None }
    }
}

static LINES: LazyLock<Vec<(Line, Mutex<Seen>)>> = LazyLock::new(|| {
    let Some(file) = larp_core::config::active().note_values.as_deref() else { return Vec::new() };
    let text = std::fs::read_to_string(file).unwrap_or_else(|e| {
        tracing::warn!("note_values {}: {e}", file.display());
        String::new()
    });
    let lines: Vec<_> = text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')).filter_map(|l| {
        let line = Line::read(l);
        if line.is_none() {
            tracing::warn!("note_values: a line that is none: {l}");
        }
        line.map(|l| (l, Mutex::default()))
    }).collect();
    tracing::info!(lines = lines.len(), "numbers of the title's are put into the log when they change (note_values)");
    lines
});

/// A word that reads as a number with a point.
fn real(word: u32) -> Option<f32> {
    let v = f32::from_bits(word);
    (word == 0 || (1e-6..1e9).contains(&v.abs())).then_some(v)
}

fn moved(before: u32, now: u32) -> bool {
    before != now
        && match (real(before), real(now)) {
            (Some(a), Some(b)) => (a - b).abs() > 0.05 * a.abs().max(b.abs()),
            _ => true,
        }
}

fn text(words: &[u32]) -> String {
    let one = |&w: &u32| real(w).map_or_else(|| (w as i32).to_string(), |v| format!("{v:.5}"));
    words.iter().map(one).collect::<Vec<_>>().join(" ")
}

fn title_words(at: u64, words: usize) -> Option<Vec<u32>> {
    let mut bytes = vec![0u8; 4 * words];
    crate::host::read_title(at as *const u8, &mut bytes)
        .then(|| bytes.chunks_exact(4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect())
}

impl State {
    /// The title's address of a place, if so many bytes are shown there, for a job.
    fn shown_at(&self, place: Place, bytes: u64) -> Option<u64> {
        self.shown_to(true, place, bytes)
    }

    /// The same for a job (`compute`) or a draw.
    fn shown_to(&self, compute: bool, Place(slot, entry, byte): Place, bytes: u64) -> Option<u64> {
        let Some(&Root::Table(table)) = self.roots_ref(compute).get(slot) else { return None };
        let view = crate::descriptor::view(table + entry)?;
        let (at, len) = match view {
            View::Constant(at, len) => (at, u64::from(len)),
            _ => crate::descriptor::host::buffer_range(&view)?,
        };
        (byte.checked_add(bytes)? <= len).then(|| at + byte)
    }

    /// geneva (28 Dec 2026): the numbers of the title's haze for the far view (`crate::haze`), four times a second, as one of
    /// the two jobs that read them is recorded.
    fn note_haze(&self, list: &HostList, p: &HostPipeline) {
        static WANTED: LazyLock<bool> = LazyLock::new(|| larp_core::config::active().far_view.is_some());
        if !*WANTED {
            return;
        }
        let program = p.name.as_bytes().get(9..25);
        let Some(which) = crate::haze::PROGRAMS.iter().position(|h| program == Some(h.as_bytes())) else { return };
        // (The copies of the two places, how far it goes as it was last read, and when the first of the two jobs ran.)
        static SEEN: Mutex<Option<([Seen; 2], f32, Option<Instant>)>> = Mutex::new(None);
        // (Another thread at it: not this time.)
        let Ok(mut seen) = SEEN.try_lock() else { return };
        let ([numbers, far], reach, ran) = seen.get_or_insert_default();
        let now = Instant::now();
        // (One of the two at a time: they may be made for different views, and far plants would come and go between them.)
        if which == 0 {
            *ran = Some(now);
        } else if ran.is_some_and(|t| now - t < Duration::from_secs(2)) {
            return;
        }
        let read = |byte: u64, words: usize, seen: &mut Seen| {
            let at = self.shown_at(Place(0, 0xCA0, byte), 4 * words as u64)?;
            if crate::regions::owned(at as usize, 4 * words) { seen.from_card(list, at, words, now) } else { title_words(at, words) }
        };
        if let Some(word) = read(crate::haze::REACH, 1, far) {
            *reach = f32::from_bits(word[0]);
        }
        let Some(words) = read(crate::haze::FIRST, crate::haze::WORDS, numbers) else { return };
        let known = crate::haze::set(&words, *reach);
        static SAID: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        if (known && SAID.fetch_or(1, std::sync::atomic::Ordering::Relaxed) & 1 == 0)
            || (!known && *reach != 0.0 && SAID.fetch_or(2, std::sync::atomic::Ordering::Relaxed) & 2 == 0)
        {
            tracing::info!(known, reach = *reach, "the title's haze is read for the far view: {}", text(&words));
        }
    }

    /// geneva (31 Dec 2026): the light of the sky for the light in rooms (`crate::roomlight`), four times a second, as a job of
    /// the title's haze that reads it is recorded.
    fn note_sky(&self, list: &HostList, p: &HostPipeline) {
        use crate::roomlight::{SKY, SKY_AT};
        if p.name.as_bytes().get(9..25) != Some(SKY.as_bytes()) || !crate::roomlight::wanted() {
            return;
        }
        static SEEN: Mutex<Option<Seen>> = Mutex::new(None);
        // (Another thread at it: not this time.)
        let Ok(mut seen) = SEEN.try_lock() else { return };
        let Some(at) = self.shown_at(Place(SKY_AT.0, SKY_AT.1, SKY_AT.2), 16) else { return };
        let words = if crate::regions::owned(at as usize, 16) {
            seen.get_or_insert_default().from_card(list, at, 4, Instant::now())
        } else {
            title_words(at, 4)
        };
        if let Some(words) = words {
            crate::roomlight::sky(&words);
        }
    }

    /// Where the card has the record a job for rays that missed goes by (`crate::gleam`), held by the list.
    pub(super) fn look_of_pixels(&self, list: &HostList) -> Option<u64> {
        let (slot, entry, byte) = crate::gleam::LOOK;
        let bytes = 4 * crate::gleam::LOOK_WORDS as u64;
        let at = self.shown_at(Place(slot, entry, byte), bytes)?;
        let copy = crate::shadow::find(at, bytes).filter(|copy| copy.left(at) >= bytes)?;
        list.hold_copy(&copy, (at, bytes));
        Some(copy.gpu(at))
    }

    /// The draw that sets the title's exposure is about to be recorded: its camera's settings (`crate::roomlight`).
    pub(super) fn note_camera(&self) {
        use crate::roomlight::{CAMERA_AT, CAMERA_WORDS};
        let place = Place(CAMERA_AT.0, CAMERA_AT.1, CAMERA_AT.2);
        let words = self.shown_to(false, place, 4 * CAMERA_WORDS as u64).and_then(|at| title_words(at, CAMERA_WORDS));
        match words {
            Some(words) => crate::roomlight::camera(&words),
            None => once!("light in rooms: the settings of the title's camera are not where they were"),
        }
    }

    /// The compute job about to be recorded with everything bound for `p`.
    pub(super) fn note_values(&self, list: &HostList, p: &HostPipeline) {
        self.note_haze(list, p);
        self.note_sky(list, p);
        for (line, seen) in LINES.iter().filter(|(l, _)| l.is_of(&p.name)) {
            let mut place = line.at;
            let mut record = String::new();
            if let Some((bytes, number)) = line.record {
                let Some(n) = self.shown_at(number, 4).and_then(|at| title_words(at, 1)) else { continue };
                record = format!(" record {}", n[0] as i32);
                match u64::try_from(n[0] as i32) {
                    Ok(n) => place.2 += n * bytes,
                    // (No record: said as one with no words.)
                    Err(_) => place.1 = u64::MAX,
                }
            }
            let at = if place.1 == u64::MAX { None } else { self.shown_at(place, 4 * line.words as u64) };
            let mut s = seen.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let now = Instant::now();
            let own = at.filter(|&at| crate::regions::owned(at as usize, 4 * line.words));
            let words = match own {
                Some(at) => match s.from_card(list, at, line.words, now) {
                    Some(words) => words,
                    None => continue,
                },
                None => at.and_then(|at| title_words(at, line.words)).unwrap_or_default(),
            };
            let ran = s.ran.replace(now);
            let away = ran.map(|r| now - r).filter(|d| *d > Duration::from_millis(500));
            s.left = (s.left + 4.0 * ran.map_or(0.0, |r| (now - r).as_secs_f32())).min(40.0);
            // (What the title wrote there after the last read: the card saw that, unless it is a place written again since.)
            let late = (own.is_none() && s.at != 0 && Some(s.at) != at).then(|| title_words(s.at, s.words.len())).flatten()
                .filter(|later| later.iter().zip(&s.words).any(|(a, b)| moved(*a, *b)));
            let changed = words.len() != s.said.len() || words.iter().zip(&s.said).any(|(a, b)| moved(*b, *a));
            if ran.is_none() || changed || away.is_some() || late.is_some() {
                if s.left >= 1.0 {
                    s.left -= 1.0;
                    let mut more = String::from(if own.is_some() { ", the card's own" } else { "" });
                    if let Some(away) = away {
                        more += &format!("; first in {:.1} s", away.as_secs_f32());
                    }
                    if let Some(later) = late {
                        more += &format!("; written after they were read last time: {}", text(&later));
                    }
                    if s.unsaid > 0 {
                        more += &format!("; {} changes before it not said", s.unsaid);
                    }
                    s.unsaid = 0;
                    tracing::info!("values of {}{record} at {:#x}: {}{more}", line.name, at.unwrap_or(0), text(&words));
                } else {
                    s.unsaid += 1;
                }
                s.said.clone_from(&words);
            }
            s.at = at.unwrap_or(0);
            s.words = words;
        }
    }
}

#[test]
fn a_pipeline_of_the_haze_is_known_by_its_name() {
    for hash in crate::haze::PROGRAMS {
        let name = format!("[compute {hash}]");
        assert_eq!(name.as_bytes().get(9..25), Some(hash.as_bytes()));
    }
}

#[test]
fn a_line_names_words_or_a_record_of_a_list() {
    let line = Line::read("quality 926c46bab3b86bd6 1:0x1e0:0xc0 4").unwrap();
    assert_eq!((line.at, line.words, line.record), (Place(1, 0x1E0, 0xC0), 4, None));
    assert!(line.is_of("[compute 926c46bab3b86bd6]") && !line.is_of("[compute 915ed81ea580a276]"));
    let line = Line::read("volume 926c46bab3b86bd6 0:0x20:0 16 64 1:0x1e0:0xc0").unwrap();
    assert_eq!(line.record, Some((64, Place(1, 0x1E0, 0xC0))));
    for no in ["a 926c46bab3b86bd6 1:2 4", "a 926c46ba 1:2:3 4", "a 926c46bab3b86bd6 1:2:3 4 5", "a 926c46bab3b86bd6 1:2:3 0", "a 926c46bab3b86bd6"] {
        assert_eq!(Line::read(no), None, "{no}");
    }
}

#[test]
fn a_word_has_moved_when_it_is_another_number_or_a_twentieth_off() {
    let f = f32::to_bits;
    assert!(!moved(f(1.0), f(1.04)) && moved(f(1.0), f(1.06)) && moved(f(0.0), f(1e-3)) && !moved(f(-2.0), f(-2.05)));
    assert!(moved(u32::MAX, 3) && moved(3, 4) && !moved(3, 3));
    assert_eq!(text(&[f(0.5), u32::MAX, 3]), "0.50000 -1 3");
}
