//! geneva (31 Dec 2026): rain where the card's word on it never comes, or is wrong.
//!
//! The title's rain falls by place. The card works out the clouds, the rain under them and a small map of the camera's
//! surroundings, which the title copies back; ten times what that map has at the camera is how much rain falls there. In more
//! than twenty hours of play no drop was seen. Two faults of ours would do that: the map never arrives (all its bytes are 0, as
//! before its first copy), or it arrives and has no rain in it though the weather asks for rain nearly everywhere. The title
//! takes either for a dry place, for ever.
//!
//! Then, and only then, the rain at the camera is worked out here from what the weather gives the card, by the card's own rule
//! (`136986812880cead`, `6336cb3769fc53d7`): the weather's strength, times how much of the sky is to rain. Under a clear sky
//! that is 0.
//!
//! The one call replaced: `apps/larp` `hooks.rs` `rain_by_place`; its table: `larp_game::hooks::RainByPlace`.

use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use larp_game::hooks::RainByPlace;

static HOOK: OnceLock<(&'static RainByPlace, usize)> = OnceLock::new();

/// So long without a byte in it the map is taken for one that does not come.
const NEVER: Duration = Duration::from_secs(10);
/// So long without rain in it, though it is to rain nearly everywhere, the map is taken for a wrong one.
const DRY: Duration = Duration::from_secs(60);

/// The bytes of a cell of the map, and which of them is the rain.
const CELL: usize = 8;
const RAIN: usize = 2;

/// Which of the eight numbers the title reads for a place is the rain, and what it takes it times.
const AT: usize = 2;
const TIMES: f32 = 10.0;

/// How much of the sky is to rain, from which on it rains under every cloud, and well.
const NEARLY_ALL: f32 = 0.75;

/// The rain (0 to 1) a place gets on the whole of a weather of this strength and cover. The card has, under a cloud, the
/// strength times a number that goes from `2 cover - 1` to `2 cover` with a picture of noise, held to 0 to 1; this is its middle.
fn asked(strength: f32, cover: f32) -> f32 {
    let rain = (TIMES * strength).clamp(0.0, 1.0) * (2.0 * cover - 0.5).clamp(0.0, 1.0);
    if rain.is_finite() { rain } else { 0.0 }
}

/// What a look at the map found: whether it holds anything, the most rain of a cell (of 255), the cells with rain.
#[derive(Clone, Copy, Default, PartialEq, Debug)]
struct Look {
    holds: bool,
    most: u8,
    cells: u32,
}

fn look(words: impl Iterator<Item = u64>) -> Look {
    let mut l = Look::default();
    for word in words {
        l.holds |= word != 0;
        let rain = word.to_le_bytes()[RAIN];
        l.most = l.most.max(rain);
        l.cells += u32::from(rain != 0);
    }
    l
}

#[derive(Default)]
struct State {
    looked: Option<Instant>,
    empty_since: Option<Instant>,
    never: bool,
    dry_since: Option<Instant>,
    dry: bool,
    last: Look,
    /// Said: that the map comes, that it does not, that it stays dry; and when it was last said that rain is asked for.
    said: [bool; 3],
    rain: Option<Instant>,
}

impl State {
    /// (`wet`: it is to rain nearly everywhere.)
    fn see(&mut self, now: Instant, look: Look, wet: bool) {
        self.looked = Some(now);
        self.last = look;
        let long = |is: bool, since: &mut Option<Instant>, enough: Duration| {
            if !is {
                *since = None;
            }
            is && now.duration_since(*since.get_or_insert(now)) >= enough
        };
        self.never = long(!look.holds, &mut self.empty_since, NEVER);
        self.dry = long(look.holds && look.cells == 0 && wet, &mut self.dry_since, DRY);
    }
}

static STATE: Mutex<State> = Mutex::new(State {
    looked: None,
    empty_since: None,
    never: false,
    dry_since: None,
    dry: false,
    last: Look { holds: false, most: 0, cells: 0 },
    said: [false; 3],
    rain: None,
});

/// The call is about to be replaced in the image at `base`.
pub fn hooked(table: &'static RainByPlace, base: usize) {
    let _ = HOOK.set((table, base));
}

/// The title's function that reads the map: where to put the eight numbers, and the place.
type Read = extern "system" fn(*mut [f32; 8], *const [f32; 4]) -> usize;

/// The map read at `place` for the drops of a frame, as the title does it; and the rain of it put right where the map cannot be.
///
/// # Safety
/// The title's own call: `out` has room for eight floats, `place` is one it may read, both as that function takes them.
pub unsafe fn read(out: *mut [f32; 8], place: *const [f32; 4]) -> usize {
    let Some(&(table, base)) = HOOK.get() else { return 0 };
    // SAFETY: the function of this exact image that the call named (its bytes were compared), with that call's arguments.
    let gave = unsafe { std::mem::transmute::<usize, Read>(base + table.read) }(out, place);
    // SAFETY: floats in the image's own data, which the title's weather writes; any value is one it had.
    let [cover, strength, overall] =
        [table.cover, table.strength, table.overall].map(|at| f32::from_bits(unsafe { ((base + at) as *const u32).read_volatile() }));
    let rain = asked(strength, cover);
    let mut state = STATE.lock().unwrap_or_else(PoisonError::into_inner);
    let now = Instant::now();
    if state.looked.is_none_or(|t| now.duration_since(t) >= Duration::from_secs(1)) {
        let words = table.grid_len / CELL;
        // SAFETY: the title's own copy of the map in the image's data, on eight bytes; written by its render thread between
        // our reads at worst.
        let map = look((0..words).map(|k| unsafe { ((base + table.grid) as *const u64).add(k).read_volatile() }));
        state.see(now, map, cover >= NEARLY_ALL && rain > 0.1);
        // SAFETY: as above, written by the call a moment ago.
        let here = TIMES * unsafe { (*out)[AT] };
        let Look { most, cells, .. } = state.last;
        if state.last.holds && !std::mem::replace(&mut state.said[0], true) {
            tracing::info!(most, cells, of = words, "rain: the card's map of the camera's surroundings comes");
        }
        if state.never && !std::mem::replace(&mut state.said[1], true) {
            tracing::warn!(cover, strength, "rain: the card's map of the camera's surroundings is empty for ten seconds: the rain is worked out from the weather");
        }
        if state.dry && !std::mem::replace(&mut state.said[2], true) {
            tracing::warn!(cover, strength, "rain: it is to rain nearly everywhere and the card's map has none for a minute: the rain is worked out from the weather");
        }
        if (rain > 0.02 || overall > 0.02 || most > 2) && state.rain.is_none_or(|t| now.duration_since(t) >= Duration::from_secs(30)) {
            state.rain = Some(now);
            let taken = if state.never || state.dry { "the weather's" } else { "the map's" };
            tracing::info!(cover, strength, weathers = rain, overall, here, most, cells, of = words, taken, "rain: asked for");
        }
    }
    if state.never || state.dry {
        // SAFETY: as above.
        unsafe { (*out)[AT] = (*out)[AT].max(rain / TIMES) };
    }
    gave
}

#[test]
fn the_rain_of_a_weather_is_the_card_s_rule_at_its_middle() {
    assert_eq!((asked(0.0, 1.0), asked(1.0, 0.0), asked(1.0, 0.25)), (0.0, 0.0, 0.0));
    assert_eq!((asked(0.1, 1.0), asked(1.0, 0.75), asked(0.05, 0.75)), (1.0, 1.0, 0.5));
    assert!((asked(0.2, 0.5) - 0.5).abs() < 1e-6 && asked(f32::NAN, 1.0) == 0.0);
}

#[test]
fn a_map_counts_as_none_after_ten_empty_seconds_and_as_there_at_its_first_byte() {
    let dry = look([0u64, 0].into_iter());
    let clouds = look([0u64, 0x0000_0000_0000_0040].into_iter());
    let rain = look([0x0000_0000_0020_0001u64, 0x0000_0000_0080_0000, 0].into_iter());
    assert_eq!((dry.holds, clouds, rain), (false, Look { holds: true, most: 0, cells: 0 }, Look { holds: true, most: 0x80, cells: 2 }));
    let start = Instant::now();
    let at = |s: u64| start + Duration::from_secs(s);
    let mut state = State::default();
    let mut then = |s: u64, look: Look, wet: bool| {
        state.see(at(s), look, wet);
        (state.never, state.dry)
    };
    assert_eq!((then(0, dry, false), then(9, dry, false), then(10, dry, false)), ((false, false), (false, false), (true, false)));
    assert_eq!((then(11, clouds, false), then(12, dry, false), then(21, dry, false), then(22, dry, false)), ((false, false), (false, false), (false, false), (true, false)));
    // (A map with clouds and no rain counts for a minute under a sky that is to rain, and from its first drop on it is right.)
    assert_eq!((then(100, clouds, true), then(159, clouds, true), then(160, clouds, true)), ((false, false), (false, false), (false, true)));
    assert_eq!((then(161, rain, true), then(162, clouds, true), then(222, clouds, true)), ((false, false), (false, false), (false, true)));
    assert_eq!((then(223, clouds, false), then(400, clouds, false), then(401, clouds, true)), ((false, false), (false, false), (false, false)));
}

/// The title's function stood in for: a dry map.
#[cfg(test)]
extern "system" fn a_dry_map(out: *mut [f32; 8], place: *const [f32; 4]) -> usize {
    // SAFETY: the test's own.
    unsafe { *out = [(*place)[0], 0.0, 0.0, 0.0, 0.5, 0.0, 0.0, 0.0] };
    out as usize
}

#[test]
fn the_title_s_numbers_are_passed_on_and_rain_put_in_where_the_map_never_came() {
    // (An image of a map that never came, and a weather that wants half of what it may have.)
    #[repr(align(16))]
    struct Image([u32; 32]);
    static IMAGE: OnceLock<Box<Image>> = OnceLock::new();
    let mut image = Box::new(Image([0; 32]));
    (image.0[0], image.0[1], image.0[2]) = (1.0f32.to_bits(), 0.05f32.to_bits(), 0.0f32.to_bits());
    let base = std::ptr::from_ref(&**IMAGE.get_or_init(|| image)) as usize;
    let table = RainByPlace {
        ask: larp_game::mips::CallSite { rva: 0, bytes: [0; 5] },
        read: (a_dry_map as *const () as usize).wrapping_sub(base),
        cover: 0,
        strength: 4,
        overall: 8,
        grid: 64,
        grid_len: 64,
    };
    let _ = HOOK.set((Box::leak(Box::new(table)), base));
    let (mut out, place) = ([9.0f32; 8], [3.0f32, 0.0, 0.0, 0.0]);
    // SAFETY: arrays of this test.
    let gave = unsafe { read(&mut out, &place) };
    assert_eq!((gave, out), (std::ptr::from_ref(&out) as usize, [3.0, 0.0, 0.0, 0.0, 0.5, 0.0, 0.0, 0.0]));
    // (Ten seconds later.)
    STATE.lock().unwrap().never = true;
    // SAFETY: as above.
    unsafe { read(&mut out, &place) };
    assert!((out[AT] * TIMES - 0.5).abs() < 1e-6 && out[0] == 3.0 && out[4] == 0.5, "{out:?}");
}
