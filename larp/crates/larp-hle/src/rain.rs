//! geneva (1 Jan 2027): rain in those wet weathers of free play whose preset carries none (`rain_fix = 1`).
//!
//! Adapted and cut down from `apps/larp/src/rain.rs` of VODKA 0.9.0 (GPL-3.0-or-later), which is kGierek's rebase (VODKA #2326,
//! first #1652) of Enlil's rain fix (GPL-3.0-or-later), based on KetcappDev's Larp Universal Rain Fix (MIT,
//! <https://github.com/KetcappDev/Larp-Universal-Rain-Fix>); the skies and the modifiers of showers are by CUWF (VODKA #4407).
//! Which kind borrows from which, the hashes, what is checked before it is followed and how missions and scenes are known come from
//! there.
//!
//! The title keeps a table of weather kinds. Each names a preset (rain, sun, wind, its day's values) and a modifier for its sky.
//! In the title's data wet kinds of free play point to a preset with the rain amount 0, as the other port found. After each update
//! of the weather the two active kinds are looked at. A wet one whose preset has no rain gets, as long as it is active, preset and
//! sky of the base kind that rains; and the amount, blended as the title blends the two, goes into the title's own override while
//! that one says "not set". In a mission, in a scene with an atmosphere of its own, whenever a script picks the weather, and once
//! the kind is over, all of it is put back. (The other port goes on where a kind is forced, for trainers. Here a script's word
//! counts.)
//!
//! What does what, by reading the title's code: the preset's own number makes no drops (only the talk of people and a weather set at
//! once look at it). With the preset comes its day: how much of the sky is to rain and how strongly, from which the card makes the
//! rain by place and the wet ground. The override makes the drops, and the title's own numbers for wetness and puddles follow them.
//!
//! With `rainplace.rs`: that one answers how much rain the card's map has at the camera. While our amount is in the override the
//! title takes the amount instead, everywhere alike; with the override given back the map counts again.
//!
//! Flags: `rain_says` writes the line of the log also with the setting off (the hook is placed if the flag is on at the start),
//! and every half minute; `rain_off` puts everything back while it is on; `rain_no_amount` leaves the override alone; `rain_now`, a
//! test, takes every kind for rain.
//!
//! The hook: `apps/larp` `hooks.rs` `rain_fix`; its table: `larp_game::hooks::WeatherRain`.

use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use larp_game::hooks::WeatherRain;

use crate::trial::flag;

/// A kind's record, and in it: eight hashes of modifiers (the first is the sky's), its preset, and what names it.
const RECORD: usize = 0x38;
const SKY: usize = 0x04;
const PRESET: usize = 0x28;
const NAMED: usize = 0x30;
/// The amount of rain in a preset.
const RAIN_AT: usize = 0x18;
/// The kinds before this one are the base kinds, which may go by their record's first word.
const BASES: usize = 17;
/// A table of more kinds than this is none.
const MOST: usize = 512;

/// The base kinds that rain, by their place in the table.
const DRIZZLE: usize = 7;
const RAIN: usize = 8;
const THUNDERSTORM: usize = 10;
const HURRICANE: usize = 11;
const SHOWER: usize = 12;
const WET: [usize; 5] = [DRIZZLE, RAIN, THUNDERSTORM, HURRICANE, SHOWER];

/// The hash the title knows a name by.
const fn joaat(name: &str) -> u32 {
    let (bytes, mut hash, mut i) = (name.as_bytes(), 0u32, 0);
    while i < bytes.len() {
        hash = hash.wrapping_add(bytes[i].to_ascii_lowercase() as u32);
        hash = hash.wrapping_add(hash << 10);
        hash ^= hash >> 6;
        i += 1;
    }
    hash = hash.wrapping_add(hash << 3);
    hash ^= hash >> 11;
    hash.wrapping_add(hash << 15)
}

/// The names of wet kinds, each with the base kind that rains as it should.
const KINDS: [(u32, usize); 11] = [
    (joaat("drizzle"), DRIZZLE),
    (joaat("rain"), RAIN),
    (joaat("thunder"), RAIN),
    (joaat("heavyrain"), THUNDERSTORM),
    (joaat("heavyshower"), THUNDERSTORM),
    (joaat("thunderstorm"), THUNDERSTORM),
    (joaat("thunderlightning"), THUNDERSTORM),
    (joaat("tropicalstorm"), HURRICANE),
    (joaat("hurricane"), HURRICANE),
    (joaat("shower"), SHOWER),
    (joaat("showers"), SHOWER),
];

/// How water falls by a kind's modifier.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Falls {
    Drizzle,
    Rain,
    Heavy,
}

/// The modifiers that make the sound of rain, with the strength their names tell.
const MODIFIERS: [(u32, Falls, f32); 15] = [
    (joaat("w_mod_precip_20_drizzle"), Falls::Drizzle, 0.2),
    (joaat("w_mod_precip_40_drizzle"), Falls::Drizzle, 0.4),
    (joaat("w_mod_precip_60_drizzle"), Falls::Drizzle, 0.6),
    (joaat("w_mod_precip_80_drizzle"), Falls::Drizzle, 0.8),
    (joaat("w_mod_precip_100_drizzle"), Falls::Drizzle, 1.0),
    (joaat("w_mod_precip_20_rain"), Falls::Rain, 0.2),
    (joaat("w_mod_precip_40_rain"), Falls::Rain, 0.4),
    (joaat("w_mod_precip_60_rain"), Falls::Rain, 0.6),
    (joaat("w_mod_precip_80_rain"), Falls::Rain, 0.8),
    (joaat("w_mod_precip_100_rain"), Falls::Rain, 1.0),
    (joaat("w_mod_precip_20_heavyrain"), Falls::Heavy, 0.2),
    (joaat("w_mod_precip_40_heavyrain"), Falls::Heavy, 0.4),
    (joaat("w_mod_precip_60_heavyrain"), Falls::Heavy, 0.6),
    (joaat("w_mod_precip_80_heavyrain"), Falls::Heavy, 0.8),
    (joaat("w_mod_precip_100_heavyrain"), Falls::Heavy, 1.0),
];

/// The title has thunder without rain too: these are wet only where a modifier makes the sound of rain.
const MAY_BE_DRY: [u32; 2] = [joaat("thunder"), joaat("thunderlightning")];

/// The base kind for a wet kind of this name; a shower goes by its modifier, so that what is seen fits what is heard.
fn base_of(name: u32, falls: Option<(Falls, f32)>) -> Option<usize> {
    if falls.is_none() && MAY_BE_DRY.contains(&name) {
        return None;
    }
    let base = KINDS.iter().find(|k| k.0 == name)?.1;
    Some(match falls {
        _ if base != SHOWER => base,
        Some((Falls::Heavy, s)) => if s >= 0.6 { THUNDERSTORM } else { RAIN },
        Some((Falls::Rain, s)) if s >= 0.6 => RAIN,
        Some((Falls::Rain, s)) if s >= 0.4 => DRIZZLE,
        _ => base,
    })
}

/// A range of memory that is there and can be read: from, to, and whether it can be written.
type Range = (usize, usize, bool);

#[cfg(test)]
thread_local!(static ASKED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) });

/// The range around an address, by Windows.
fn range_of(at: usize) -> Option<Range> {
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEMORY_BASIC_INFORMATION, PAGE_EXECUTE_READ, PAGE_EXECUTE_READWRITE, PAGE_EXECUTE_WRITECOPY, PAGE_GUARD, PAGE_READONLY,
        PAGE_READWRITE, PAGE_WRITECOPY, VirtualQuery,
    };
    #[cfg(test)]
    ASKED.set(ASKED.get() + 1);
    let size = size_of::<MEMORY_BASIC_INFORMATION>();
    // SAFETY: plain data, which the call fills.
    let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: the call only looks the address up; the structure has the size it is given.
    if unsafe { VirtualQuery(at as *const _, &mut info, size) } != size {
        return None;
    }
    let writes = info.Protect & (PAGE_READWRITE | PAGE_WRITECOPY | PAGE_EXECUTE_READWRITE | PAGE_EXECUTE_WRITECOPY) != 0;
    let reads = writes || info.Protect & (PAGE_READONLY | PAGE_EXECUTE_READ) != 0;
    let from = info.BaseAddress as usize;
    (info.State == MEM_COMMIT && info.Protect & PAGE_GUARD == 0 && reads).then(|| (from, from.saturating_add(info.RegionSize), writes))
}

/// The ranges found so far. (Windows is asked once for each, not at every update: that call waits for the same lock as the card's
/// memory work. All is forgotten when the title's table is another one.)
struct Mapped {
    ranges: [Range; 16],
    next: usize,
}

impl Mapped {
    const NONE: Self = Self { ranges: [(0, 0, false); 16], next: 0 };

    fn holds(&mut self, at: usize, len: usize, write: bool) -> bool {
        let Some(end) = at.checked_add(len).filter(|_| at >= 0x1_0000) else { return false };
        let fits = |r: &Range| r.0 <= at && end <= r.1 && (r.2 || !write);
        if self.ranges.iter().any(fits) {
            return true;
        }
        let Some(found) = range_of(at) else { return false };
        self.ranges[self.next] = found;
        self.next = (self.next + 1) % self.ranges.len();
        fits(&found)
    }

    /// The word at an address that came from the title's data, if it is one.
    fn word(&mut self, at: usize) -> Option<u32> {
        // SAFETY: on four bytes and found there to be read; the title reads these same records in this same update.
        (at.is_multiple_of(4) && self.holds(at, 4, false)).then(|| unsafe { (at as *const u32).read_volatile() })
    }

    fn rain_of(&mut self, preset: usize) -> Option<f32> {
        if preset == 0 {
            return Some(0.0);
        }
        let rain = f32::from_bits(self.word(preset.checked_add(RAIN_AT)?)?);
        rain.is_finite().then(|| rain.max(0.0))
    }
}

/// A record changed by us: preset and sky, each as it was and as it is from us.
#[derive(Clone, Copy, PartialEq, Debug)]
struct Patch {
    index: usize,
    name: u32,
    base: usize,
    /// The rain of its own preset.
    own: f32,
    preset: [usize; 2],
    sky: [u32; 2],
}
type Patches = [Option<Patch>; 2];

/// The active kinds and the share of the second one. (`to` -1, or the same as `from`: only one.)
#[derive(Clone, Copy, PartialEq, Debug)]
struct Blend {
    from: i32,
    to: i32,
    share: f32,
}

struct Plan {
    patches: Patches,
    amount: f32,
}

// What an update came to, as the log has it.
const GIVEN: &str = "rain is given";
const NO_AMOUNT: &str = "the kinds are cured, the override is left alone (rain_no_amount)";
const DRY: &str = "dry weather, nothing to do";
const OFF: &str = "held back: rain_fix is not set";
const FLAG_OFF: &str = "held back: the flag rain_off";
const MISSION: &str = "held back: a mission runs";
const SCENE: &str = "held back: a mission or a scene has loaded an atmosphere";
const FORCED: &str = "held back: a script forces a kind";
const GOING: &str = "held back: a script goes over to a kind";
const NO_TABLE: &str = "held back: no whole table of kinds";
const NO_RECORD: &str = "held back: a kind's record does not lead to memory that is there";
const DRY_BASE: &str = "held back: a base kind that should rain does not";
const TITLES: &str = "the override has an amount of the title's own, it stays";
const AT_ONCE: &str = "held back: the title wrote in the same moment";

/// The title's table of kinds.
#[derive(Clone, Copy)]
struct Table {
    at: usize,
    count: usize,
    /// Every kind is taken for rain (the flag `rain_now`).
    all_rain: bool,
}

impl Table {
    fn new(at: usize, count: u32, mapped: &mut Mapped) -> Option<Self> {
        let count = count as usize;
        (count > BASES && count <= MOST && at.is_multiple_of(8) && mapped.holds(at, count * RECORD, true)).then_some(Self { at, count, all_rain: false })
    }

    fn word(&self, index: usize, field: usize) -> Option<&AtomicU32> {
        // SAFETY: inside the table, which is there to be read and written, on four bytes.
        (index < self.count).then(|| unsafe { AtomicU32::from_ptr((self.at + index * RECORD + field) as *mut u32) })
    }

    fn pointer(&self, index: usize, field: usize) -> Option<&AtomicUsize> {
        // SAFETY: as above, on eight bytes.
        (index < self.count).then(|| unsafe { AtomicUsize::from_ptr((self.at + index * RECORD + field) as *mut usize) })
    }

    fn name(&self, index: usize, mapped: &mut Mapped) -> Option<u32> {
        match self.pointer(index, NAMED)?.load(Relaxed) {
            0 if index < BASES => Some(self.word(index, 0)?.load(Relaxed)),
            0 => Some(0),
            named => mapped.word(named),
        }
    }

    /// What the modifiers after the sky's say of falling water.
    fn falls(&self, index: usize) -> Option<(Falls, f32)> {
        (1..8).find_map(|k| {
            let hash = self.word(index, SKY + 4 * k)?.load(Relaxed);
            MODIFIERS.iter().find(|m| m.0 == hash).map(|m| (m.1, m.2))
        })
    }

    /// How much rain an active kind is to give, and what its record needs for it. None: something it leads to is not there.
    fn cure(&self, index: i32, ours: &Patches, mapped: &mut Mapped) -> Option<(f32, Option<Patch>)> {
        let index = usize::try_from(index).ok()?;
        let (preset, sky) = (self.pointer(index, PRESET)?.load(Relaxed), self.word(index, SKY)?.load(Relaxed));
        let name = self.name(index, mapped)?;
        let now = mapped.rain_of(preset)?;
        let falls = self.falls(index);
        let base = if self.all_rain { Some(RAIN) } else { base_of(name, falls) };
        let Some(base) = base else { return Some((now, None)) };
        // (The title may put back the preset alone: a sky of ours is then still to be known as ours.)
        let is_ours = |p: &&Patch| {
            p.index == index && p.name == name && (p.preset[1] == preset || p.preset[0] == preset && p.sky[1] == sky && p.sky[0] != sky)
        };
        let patch = match ours.iter().flatten().find(is_ours) {
            Some(p) => Some(*p),
            None if now > 0.0 => None,
            None => {
                let (from, above) = (self.pointer(base, PRESET)?.load(Relaxed), self.word(base, SKY)?.load(Relaxed));
                Some(Patch { index, name, base, own: now, preset: [preset, from], sky: [sky, above] })
            }
        };
        let rain = patch.map_or(Some(now), |p| mapped.rain_of(p.preset[1]))?;
        // (What the modifier's name tells is the least: it never takes from the data's own rain.)
        Some((rain.max(falls.map_or(0.0, |f| f.1)), patch))
    }

    fn plan(&self, blend: Blend, ours: &Patches, mapped: &mut Mapped) -> Result<Plan, &'static str> {
        let (from, first) = self.cure(blend.from, ours, mapped).ok_or(NO_RECORD)?;
        let (to, second) = match blend.to {
            to if to == -1 || to == blend.from => (from, None),
            to => self.cure(to, ours, mapped).ok_or(NO_RECORD)?,
        };
        let share = if blend.share.is_finite() { blend.share.clamp(0.0, 1.0) } else { 0.0 };
        let amount = (from * (1.0 - share) + to * share).min(1.0);
        if amount <= 0.0 {
            return Err(DRY);
        }
        let patches = [first, second];
        let new = patches.iter().flatten().any(|p| !ours.contains(&Some(*p)));
        // (Before anything new is written the base kinds have to be what they are taken for: every one of them rains.)
        if new && !WET.iter().all(|&i| self.pointer(i, PRESET).and_then(|p| mapped.rain_of(p.load(Relaxed))).is_some_and(|r| r > 0.0)) {
            return Err(DRY_BASE);
        }
        Ok(Plan { patches, amount })
    }

    /// False, with the record as it was, if the title has written there since it was read.
    fn put_in(&self, p: &Patch) -> bool {
        let (Some(preset), Some(sky)) = (self.pointer(p.index, PRESET), self.word(p.index, SKY)) else { return false };
        let change = preset.load(Relaxed) != p.preset[1];
        if change && preset.compare_exchange(p.preset[0], p.preset[1], Relaxed, Relaxed).is_err() {
            return false;
        }
        if sky.load(Relaxed) != p.sky[1] && sky.compare_exchange(p.sky[0], p.sky[1], Relaxed, Relaxed).is_err() {
            if change {
                let _ = preset.compare_exchange(p.preset[1], p.preset[0], Relaxed, Relaxed);
            }
            return false;
        }
        true
    }

    /// Puts a record back where it still has what came from us.
    fn put_back(&self, p: &Patch, mapped: &mut Mapped) {
        // (A save loaded meanwhile may have made the table anew in the same place.)
        if self.name(p.index, mapped) != Some(p.name) {
            return;
        }
        let (Some(preset), Some(sky)) = (self.pointer(p.index, PRESET), self.word(p.index, SKY)) else { return };
        let had = preset.load(Relaxed);
        if had == p.preset[1] && (p.preset[0] == 0 || range_of(p.preset[0]).is_some()) {
            let _ = preset.compare_exchange(p.preset[1], p.preset[0], Relaxed, Relaxed);
        }
        // (Not in a record that has yet another preset by now.)
        if p.preset.contains(&had) {
            let _ = sky.compare_exchange(p.sky[1], p.sky[0], Relaxed, Relaxed);
        }
    }

    /// A kind for the log: its place, the hash of its name, the rain of its own preset and of the one it has now.
    fn tell(&self, index: i32, ours: &Patches, mapped: &mut Mapped) -> String {
        let told = |index: i32, mapped: &mut Mapped| {
            let i = usize::try_from(index).ok()?;
            let (name, preset) = (self.name(i, mapped)?, self.pointer(i, PRESET)?.load(Relaxed));
            let now = mapped.rain_of(preset)?;
            let patch = ours.iter().flatten().find(|p| p.index == i);
            let by = match patch {
                Some(p) => format!(" by kind {} {:#010x}", p.base, self.name(p.base, mapped)?),
                None => String::new(),
            };
            let falls = self.falls(i).map_or(String::new(), |f| format!(", modifier {:?} {:.1}", f.0, f.1).to_lowercase());
            Some(format!("{i} {name:#010x} rain {:.2} now {now:.2}{by}{falls}", patch.map_or(now, |p| p.own)))
        };
        told(index, mapped).unwrap_or_else(|| format!("{index} not there"))
    }
}

struct State {
    /// The addresses of the title's table and of its loaded atmospheres.
    roots: [usize; 2],
    mapped: Mapped,
    /// Where the table was that `ours` are in.
    table: usize,
    ours: Patches,
    /// The override's bits: as the title had them, and the amount we gave.
    given: Option<[u32; 2]>,
    said: Option<((i32, i32, &'static str), Instant)>,
}

impl State {
    const NEW: Self = Self { roots: [0; 2], mapped: Mapped::NONE, table: 0, ours: [None; 2], given: None, said: None };

    /// The override gets back what it had, if it still has our amount; so does the copy the title may have taken of it meanwhile.
    fn take_back(&mut self, over: [&AtomicU32; 2]) {
        if let Some([own, ours]) = self.given.take() {
            for at in over {
                let _ = at.compare_exchange(ours, own, Relaxed, Relaxed);
            }
        }
    }

    /// The amount goes into the override while that one says "not set" or still has our last amount.
    fn give(&mut self, amount: f32, over: [&AtomicU32; 2]) -> &'static str {
        let now = over[0].load(Relaxed);
        let ours = self.given.filter(|g| g[1] == now);
        let was = f32::from_bits(now);
        if ours.is_none() && !(was.is_finite() && was < 0.0) {
            self.given = None;
            return TITLES;
        }
        let new = amount.to_bits();
        if new != now && over[0].compare_exchange(now, new, Relaxed, Relaxed).is_err() {
            self.given = None;
            return AT_ONCE;
        }
        // (The title copies the override when it holds a scene still and puts that copy back after it: an amount of ours that it
        // copied has to go on as the override does, or it would rain for ever.)
        if ours.is_some() && new != now {
            let _ = over[1].compare_exchange(now, new, Relaxed, Relaxed);
        }
        self.given = Some([ours.map_or(now, |g| g[0]), new]);
        GIVEN
    }

    fn put_all_back(&mut self, table: Table, over: [&AtomicU32; 2]) {
        for p in std::mem::take(&mut self.ours).iter().flatten() {
            table.put_back(p, &mut self.mapped);
        }
        self.take_back(over);
    }

    /// After an update of the title's: what the active kinds need goes in, what is not needed any more goes back. `held`: why
    /// nothing may be changed now.
    fn step(&mut self, table: Option<Table>, held: Option<&'static str>, blend: Blend, amount: bool, over: [&AtomicU32; 2]) -> &'static str {
        let Some(table) = table else {
            // (`ours` is kept in mind: the same table may be back in a moment.)
            self.take_back(over);
            return NO_TABLE;
        };
        if self.table != table.at {
            (self.table, self.ours) = (table.at, [None; 2]);
            self.take_back(over);
        }
        if self.ours.iter().flatten().any(|p| p.index >= table.count) {
            // The table is being filled: what can be reached goes back now, the rest when it is there again.
            for slot in &mut self.ours {
                if let Some(p) = slot.filter(|p| p.index < table.count) {
                    table.put_back(&p, &mut self.mapped);
                    *slot = None;
                }
            }
            self.take_back(over);
            return NO_TABLE;
        }
        let plan = match held {
            Some(why) => Err(why),
            None => table.plan(blend, &self.ours, &mut self.mapped),
        };
        let plan = match plan {
            Ok(plan) => plan,
            Err(why) => {
                self.put_all_back(table, over);
                return why;
            }
        };
        for p in self.ours.iter().flatten().filter(|p| !plan.patches.contains(&Some(**p))) {
            table.put_back(p, &mut self.mapped);
        }
        let all_in = plan.patches.iter().flatten().all(|p| table.put_in(p));
        self.ours = plan.patches;
        if !all_in {
            self.put_all_back(table, over);
            return AT_ONCE;
        }
        if !amount {
            self.take_back(over);
            return NO_AMOUNT;
        }
        self.give(plan.amount, over)
    }

    /// The line for the log, if one is due: the kinds or what came of them changed, at most one a second; `again`: every half minute.
    fn line(&mut self, table: Option<Table>, blend: Blend, why: &'static str, over: u32, shown: [f32; 5], again: bool) -> Option<String> {
        let key = (blend.from, blend.to, why);
        if let Some((said, when)) = self.said {
            let (new, since) = (said != key, when.elapsed());
            if !(new && since >= Duration::from_secs(1) || again && since >= Duration::from_secs(30)) {
                return None;
            }
        }
        self.said = Some((key, Instant::now()));
        let mut tell = |i: i32| table.map_or_else(|| i.to_string(), |t| t.tell(i, &self.ours, &mut self.mapped));
        let to = match blend.to {
            to if to == blend.from => "the same".to_owned(),
            -1 => "none".to_owned(),
            to => tell(to),
        };
        let from = tell(blend.from);
        let own = f32::from_bits(self.given.map_or(over, |g| g[0]));
        let [rain, cover, strength, wet, puddles] = shown;
        Some(format!(
            "kind {from}; next {to}; share {:.2}; override {own:.2} now {:.2}; {why}; the title has rain {rain:.2} cover {cover:.2} \
             strength {strength:.2} wet {wet:.2} puddles {puddles:.2}",
            blend.share,
            f32::from_bits(over),
        ))
    }
}

/// Why the title's weather is not ours to change now: as the other port knows missions and scenes, and by every way a script picks
/// a kind.
///
/// # Safety
/// As [`run`].
unsafe fn held(t: &WeatherRain, base: usize, scenes: usize, mapped: &mut Mapped) -> Option<&'static str> {
    // SAFETY: data of the image, by contract.
    let kind = |at: usize| unsafe { ((base + at) as *const i32).read_volatile() };
    // SAFETY: as above.
    if unsafe { ((base + t.mission) as *const u8).read_volatile() } != 0 {
        return Some(MISSION);
    }
    // (The loaded atmospheres: the second word is how many. An address that leads nowhere counts as some.)
    if scenes != 0 && scenes.checked_add(4).and_then(|at| mapped.word(at)) != Some(0) {
        return Some(SCENE);
    }
    if kind(t.forced) >= 0 || kind(t.laid_over) >= 0 {
        return Some(FORCED);
    }
    (kind(t.gone_over_to) != -1 || t.pair.iter().all(|&at| kind(at) != -1)).then_some(GOING)
}

/// One update's work. Answers with the line for the log, if one is due.
///
/// # Safety
/// `t` names data of the image at `base`, which is mapped; the call is on the title's thread of the weather, which keeps the table
/// and what its active records lead to.
unsafe fn run(t: &WeatherRain, base: usize, on: bool, state: &mut State) -> Option<String> {
    // SAFETY: data of the image, by contract.
    let word = |at: usize| unsafe { ((base + at) as *const u32).read_volatile() };
    // SAFETY: as above.
    let roots = [t.kinds, t.scenes].map(|at| unsafe { ((base + at) as *const usize).read_volatile() });
    // SAFETY: as above; the title writes them too, whole words each.
    let over = [t.rain, t.rain_kept].map(|at| unsafe { AtomicU32::from_ptr((base + at) as *mut u32) });
    if state.roots != roots {
        (state.roots, state.mapped) = (roots, Mapped::NONE);
    }
    let table = Table::new(roots[0], word(t.count), &mut state.mapped).map(|table| Table { all_rain: flag("rain_now"), ..table });
    let blend = Blend { from: word(t.from) as i32, to: word(t.to) as i32, share: f32::from_bits(word(t.share)) };
    let held = match on {
        false => Some(OFF),
        true if flag("rain_off") => Some(FLAG_OFF),
        // SAFETY: by contract.
        true => unsafe { held(t, base, roots[1], &mut state.mapped) },
    };
    let why = state.step(table, held, blend, !flag("rain_no_amount"), over);
    let shown = t.shown.map(|at| f32::from_bits(word(at)));
    state.line(table, blend, why, over[0].load(Relaxed), shown, flag("rain_says"))
}

static HOOK: OnceLock<(&'static WeatherRain, usize, bool)> = OnceLock::new();
static STATE: Mutex<State> = Mutex::new(State::NEW);

/// Whether the hook is asked for: to cure, or only to have said what the title carries.
pub fn wanted() -> bool {
    cures() || flag("rain_says")
}

fn cures() -> bool {
    larp_core::config::active().rain_fix == Some(true)
}

/// The weather's update is about to be hooked in the image at `base`. False: what the table names is not there.
pub fn hooked(table: &'static WeatherRain, base: usize) -> bool {
    let t = table;
    let mut mapped = Mapped::NONE;
    let read = [t.kinds, t.count, t.from, t.to, t.share, t.mission, t.scenes, t.forced, t.laid_over, t.gone_over_to];
    let there = read.iter().chain(&t.pair).chain(&t.shown).all(|at| mapped.holds(base + at, 4, false));
    let written = [t.rain, t.rain_kept].iter().all(|at| mapped.holds(base + at, 4, true));
    there && written && HOOK.set((table, base, cures())).is_ok()
}

/// The title's weather was just updated.
///
/// # Safety
/// Only from the hook of that update, on the thread it runs on, right after it.
pub unsafe fn updated() {
    let Some(&(table, base, on)) = HOOK.get() else { return };
    if !on && !flag("rain_says") {
        return;
    }
    let mut state = STATE.lock().unwrap_or_else(PoisonError::into_inner);
    // SAFETY: the table is for this image (its hash), its places were looked at in `hooked`; the rest by contract.
    if let Some(line) = unsafe { run(table, base, on, &mut state) } {
        tracing::info!("rain: {line}");
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicU64;

    use larp_game::hooks::Function;

    use super::*;

    const NOT_SET: f32 = -1.0;
    const OWN_SKY: u32 = joaat("w_mod_atmos_hipr");

    /// Nineteen kinds in plain memory: the wet base kinds rain by three quarters, the two of free play go by the name given and
    /// have a dry preset. And an image with what the table [`T`] names.
    struct World {
        records: Box<[AtomicUsize]>,
        wet: Box<[AtomicU32; 8]>,
        dry: Box<[AtomicU32; 8]>,
        name: Box<AtomicU32>,
        image: Box<[AtomicU64; 12]>,
        state: State,
    }

    const T: WeatherRain = WeatherRain {
        update: Function { rva: 0, entry: &[], rip_relative: &[] },
        kinds: 0,
        scenes: 8,
        count: 16,
        from: 20,
        to: 24,
        share: 28,
        rain: 32,
        rain_kept: 36,
        mission: 40,
        forced: 44,
        laid_over: 48,
        gone_over_to: 52,
        pair: [56, 60],
        shown: [64, 68, 72, 76, 80],
    };

    impl World {
        fn new(name: &str) -> Self {
            let preset = |rain: f32| Box::new(std::array::from_fn(|i| AtomicU32::new(if i == RAIN_AT / 4 { rain.to_bits() } else { 7 })));
            let w = Self {
                records: (0..19 * RECORD / 8).map(|_| AtomicUsize::new(0)).collect(),
                wet: preset(0.75),
                dry: preset(0.0),
                name: Box::new(AtomicU32::new(joaat(name))),
                image: Box::new(std::array::from_fn(|_| AtomicU64::new(0))),
                state: State::NEW,
            };
            let t = w.table();
            for i in 0..19 {
                let wet = WET.contains(&i);
                t.pointer(i, PRESET).unwrap().store(if wet { &w.wet } else { &w.dry }.as_ptr() as usize, Relaxed);
                t.word(i, SKY).unwrap().store(if i < BASES { 0xBA5E_0000 + i as u32 } else { OWN_SKY }, Relaxed);
                if i >= BASES {
                    t.pointer(i, NAMED).unwrap().store(w.name.as_ptr() as usize, Relaxed);
                } else if wet {
                    t.word(i, 0).unwrap().store(0xBAD, Relaxed);
                }
            }
            w.set(T.rain, NOT_SET.to_bits());
            w.set(T.rain_kept, NOT_SET.to_bits());
            for at in [T.forced, T.laid_over, T.gone_over_to, T.pair[0], T.pair[1]] {
                w.set(at, u32::MAX);
            }
            w.set(T.count, 19);
            w.image[T.kinds / 8].store(t.at as u64, Relaxed);
            w
        }

        fn table(&self) -> Table {
            Table::new(self.records.as_ptr() as usize, 19, &mut { Mapped::NONE }).unwrap()
        }

        fn at(&self, at: usize) -> &AtomicU32 {
            // SAFETY: inside the image of this test, on four bytes.
            unsafe { AtomicU32::from_ptr((self.image.as_ptr() as usize + at) as *mut u32) }
        }

        fn set(&self, at: usize, value: u32) {
            self.at(at).store(value, Relaxed);
        }

        /// An update with these kinds active, and what came of it.
        fn update(&mut self, from: i32, to: i32, share: f32) -> &'static str {
            self.line(from, to, share, true);
            self.state.said.unwrap().0.2
        }

        fn line(&mut self, from: i32, to: i32, share: f32, on: bool) -> Option<String> {
            (self.set(T.from, from as u32), self.set(T.to, to as u32), self.set(T.share, share.to_bits()));
            // (As if the last line were some seconds old: what came of each update is then in `said`.)
            self.state.said = self.state.said.map(|s| (s.0, Instant::now() - Duration::from_secs(2)));
            // SAFETY: the image and the records of this test.
            unsafe { run(&T, self.image.as_ptr() as usize, on, &mut self.state) }
        }

        fn override_(&self) -> [f32; 2] {
            [T.rain, T.rain_kept].map(|at| f32::from_bits(self.at(at).load(Relaxed)))
        }

        fn preset(&self, kind: usize) -> usize {
            self.table().pointer(kind, PRESET).unwrap().load(Relaxed)
        }

        fn sky(&self, kind: usize) -> u32 {
            self.table().word(kind, SKY).unwrap().load(Relaxed)
        }

        /// Whether a kind of free play has what the base kind `by` gives it; or else, whether all is its own.
        fn cured(&self, kind: usize, by: usize) -> bool {
            let has = (self.preset(kind), self.sky(kind));
            let own = has == (self.dry.as_ptr() as usize, OWN_SKY);
            let ours = has == (self.wet.as_ptr() as usize, 0xBA5E_0000 + by as u32);
            assert!(own || ours, "kind {kind} has neither its own nor ours: {has:x?}");
            ours
        }
    }

    #[test]
    fn the_names_give_the_hashes_of_the_other_port() {
        let kinds = [
            0x995C_7F44, 0x54A6_9840, 0xB677_829F, 0x7D71_0BF6, 0xE7CB_5783, 0x7C1C_4A13, 0x606D_FA69, 0x6515_D1FA, 0x320D_0951, 0xE726_79D5,
            0x031E_5073,
        ];
        assert_eq!(KINDS.map(|k| k.0), kinds);
        let modifiers = [
            0xCCF4_59BC, 0x342D_C4B6, 0x2C20_7B4E, 0xCE5F_F86F, 0x2ADD_2736, 0x2F81_3006, 0xDAB7_C79C, 0x7534_96AE, 0x341E_67D4, 0x2045_4440,
            0xF959_E7D1, 0xE45B_8E26, 0xF10E_1333, 0x2574_1297, 0x60CE_51BB,
        ];
        assert_eq!(MODIFIERS.map(|m| m.0), modifiers);
        assert!(KINDS.iter().all(|k| WET.contains(&k.1)) && base_of(joaat("sunny"), None).is_none());
    }

    #[test]
    fn thunder_is_dry_unless_rain_is_heard_with_it() {
        let mut w = World::new("thunder");
        assert_eq!((w.update(17, -1, 0.0), w.cured(17, RAIN), w.override_()), (DRY, false, [NOT_SET; 2]));
        w.table().word(17, SKY + 4 * 2).unwrap().store(joaat("w_mod_precip_60_rain"), Relaxed);
        assert_eq!((w.update(17, -1, 0.0), w.cured(17, RAIN), w.override_()[0]), (GIVEN, true, 0.75));
    }

    #[test]
    fn for_a_test_every_kind_is_taken_for_rain_and_goes_back_after_it() {
        let mut w = World::new("sunny");
        let over = [T.rain, T.rain_kept].map(|at| w.at(at).as_ptr() as usize);
        // SAFETY: the image of this test, on four bytes.
        let over = over.map(|at| unsafe { AtomicU32::from_ptr(at as *mut u32) });
        let (dry, wet) = (w.table(), Table { all_rain: true, ..w.table() });
        let blend = Blend { from: 17, to: 0, share: 0.5 };
        assert_eq!(w.state.step(Some(dry), None, blend, true, over), DRY);
        assert_eq!((w.state.step(Some(wet), None, blend, true, over), w.cured(17, RAIN), w.override_()[0]), (GIVEN, true, 0.75));
        assert_eq!(w.preset(0), w.wet.as_ptr() as usize);
        // (The records go back at the first update without it, the amount at the next.)
        w.state.step(Some(dry), None, blend, true, over);
        assert!(!w.cured(17, RAIN) && w.preset(0) == w.dry.as_ptr() as usize);
        assert_eq!((w.state.step(Some(dry), None, blend, true, over), w.override_()), (DRY, [NOT_SET; 2]));
    }

    #[test]
    fn a_shower_goes_by_its_modifier_and_the_other_kinds_do_not() {
        let by = |falls, s| base_of(joaat("showers"), Some((falls, s))).unwrap();
        assert_eq!([by(Falls::Heavy, 0.6), by(Falls::Heavy, 0.4)], [THUNDERSTORM, RAIN]);
        assert_eq!([by(Falls::Rain, 0.6), by(Falls::Rain, 0.4)], [RAIN, DRIZZLE]);
        assert_eq!([by(Falls::Rain, 0.2), by(Falls::Drizzle, 1.0), base_of(joaat("shower"), None).unwrap()], [SHOWER; 3]);
        assert_eq!(base_of(joaat("drizzle"), Some((Falls::Heavy, 1.0))), Some(DRIZZLE));
    }

    #[test]
    fn a_dry_wet_kind_gets_preset_sky_and_amount_and_all_of_it_goes_back() {
        let mut w = World::new("rain");
        assert_eq!(w.update(17, -1, 0.0), GIVEN);
        assert!(w.cured(17, RAIN) && !w.cured(18, RAIN));
        assert_eq!(w.override_(), [0.75, NOT_SET]);
        // (A dry base kind after it.)
        assert_eq!(w.update(0, 0, 0.0), DRY);
        assert!(!w.cured(17, RAIN));
        assert_eq!((w.override_(), w.state.given, w.state.ours), ([NOT_SET; 2], None, [None; 2]));
    }

    #[test]
    fn the_amount_is_blended_as_the_title_blends_and_ends_at_one() {
        let mut w = World::new("rain");
        let blends = [(17, 0, 0.25, 0.5625), (0, 17, 0.25, 0.1875), (17, 18, 0.5, 0.75), (17, 0, f32::NAN, 0.75), (17, 0, -3.0, 0.75)];
        for (from, to, share, amount) in blends {
            assert_eq!(w.update(from, to, share), GIVEN);
            assert_eq!(w.override_(), [amount, NOT_SET], "{from} to {to} at {share}");
        }
        // (Before a wet kind begins and once it is over there is nothing of ours.)
        assert_eq!((w.update(0, 17, 0.0), w.cured(17, RAIN)), (DRY, false));
        assert_eq!((w.update(17, 0, 1.0), w.cured(17, RAIN)), (DRY, false));
        w.wet[RAIN_AT / 4].store(3.0f32.to_bits(), Relaxed);
        assert_eq!((w.update(17, 17, 0.5), w.override_()), (GIVEN, [1.0, NOT_SET]));
    }

    #[test]
    fn the_least_amount_is_what_the_modifier_tells() {
        let mut w = World::new("showers");
        w.table().word(17, SKY + 4 * 3).unwrap().store(joaat("w_mod_precip_100_heavyrain"), Relaxed);
        w.table().word(18, SKY + 4 * 3).unwrap().store(joaat("w_mod_precip_20_drizzle"), Relaxed);
        assert_eq!((w.update(17, -1, 0.0), w.override_()[0], w.cured(17, THUNDERSTORM)), (GIVEN, 1.0, true));
        assert_eq!((w.update(18, -1, 0.0), w.override_()[0], w.cured(18, SHOWER)), (GIVEN, 0.75, true));
    }

    #[test]
    fn a_kind_with_rain_of_its_own_keeps_its_record() {
        let mut w = World::new("rain");
        w.dry[RAIN_AT / 4].store(0.5f32.to_bits(), Relaxed);
        assert_eq!((w.update(17, -1, 0.0), w.override_()), (GIVEN, [0.5, NOT_SET]));
        assert!(!w.cured(17, RAIN) && w.state.ours == [None; 2]);
    }

    #[test]
    fn nothing_is_written_when_a_base_kind_does_not_rain() {
        let mut w = World::new("rain");
        w.table().pointer(HURRICANE, PRESET).unwrap().store(w.dry.as_ptr() as usize, Relaxed);
        assert_eq!((w.update(17, 18, 0.5), w.override_()), (DRY_BASE, [NOT_SET; 2]));
        assert!(!w.cured(17, RAIN) && !w.cured(18, RAIN));
    }

    #[test]
    fn missions_scenes_and_scripts_hold_it_back() {
        let mut w = World::new("rain");
        let scenes = Box::new([AtomicU32::new(64), AtomicU32::new(0)]);
        let scenes_at = scenes.as_ptr() as u64;
        let cases: [(&str, usize, u32, u32); 6] = [
            (MISSION, T.mission, 1, 0),
            (FORCED, T.forced, 3, u32::MAX),
            (FORCED, T.laid_over, 0, u32::MAX),
            (GOING, T.gone_over_to, 17, u32::MAX),
            (SCENE, T.scenes, 0x10, 0),
            (SCENE, T.scenes, 0x1_0002, 0),
        ];
        for (why, at, on, off) in cases {
            assert_eq!((w.update(17, 18, 0.5), w.cured(17, RAIN), w.cured(18, RAIN)), (GIVEN, true, true), "before {why}");
            w.set(at, on);
            assert_eq!((w.update(17, 18, 0.5), w.cured(17, RAIN), w.cured(18, RAIN)), (why, false, false));
            assert_eq!(w.override_(), [NOT_SET; 2], "{why}");
            w.set(at, off);
        }
        // (The loaded atmospheres are there but none is in; then one. A script's pair counts once both are set.)
        w.image[T.scenes / 8].store(scenes_at, Relaxed);
        assert_eq!(w.update(17, 18, 0.5), GIVEN);
        scenes[1].store(1, Relaxed);
        assert_eq!((w.update(17, 18, 0.5), w.cured(17, RAIN)), (SCENE, false));
        scenes[1].store(0, Relaxed);
        w.set(T.pair[0], 4);
        assert_eq!(w.update(17, 18, 0.5), GIVEN);
        w.set(T.pair[1], 5);
        assert_eq!((w.update(17, 18, 0.5), w.cured(18, RAIN), w.override_()), (GOING, false, [NOT_SET; 2]));
    }

    #[test]
    fn what_the_title_writes_itself_stays() {
        let mut w = World::new("rain");
        // (Its own amount before ours: the kinds are cured, the amount is left.)
        w.set(T.rain, 0.25f32.to_bits());
        assert_eq!((w.update(17, -1, 0.0), w.cured(17, RAIN), w.override_()[0]), (TITLES, true, 0.25));
        assert_eq!((w.update(0, -1, 0.0), w.cured(17, RAIN), w.override_()[0]), (DRY, false, 0.25));
        // (Its own amount over ours, then "not set" again: ours once more.)
        w.set(T.rain, NOT_SET.to_bits());
        assert_eq!(w.update(17, -1, 0.0), GIVEN);
        w.set(T.rain, 0.5f32.to_bits());
        assert_eq!((w.update(17, -1, 0.0), w.override_()[0]), (TITLES, 0.5));
        w.set(T.rain, NOT_SET.to_bits());
        assert_eq!((w.update(17, -1, 0.0), w.override_()[0]), (GIVEN, 0.75));
        // (Another preset in the record: it stays, and the sky is not touched either.)
        let third = Box::new(std::array::from_fn::<_, 8, _>(|_| AtomicU32::new(0.5f32.to_bits())));
        w.table().pointer(17, PRESET).unwrap().store(third.as_ptr() as usize, Relaxed);
        assert_eq!(w.update(0, -1, 0.0), DRY);
        assert_eq!((w.preset(17), w.sky(17)), (third.as_ptr() as usize, 0xBA5E_0008));
    }

    #[test]
    fn a_preset_put_back_alone_is_ours_again_with_its_own_sky_remembered() {
        let mut w = World::new("rain");
        assert_eq!(w.update(17, -1, 0.0), GIVEN);
        w.table().pointer(17, PRESET).unwrap().store(w.dry.as_ptr() as usize, Relaxed);
        assert_eq!((w.update(17, -1, 0.0), w.cured(17, RAIN)), (GIVEN, true));
        assert_eq!((w.update(0, -1, 0.0), w.cured(17, RAIN)), (DRY, false));
        // (And a sky the title writes anew is taken for the kind's own.)
        assert_eq!(w.update(17, -1, 0.0), GIVEN);
        w.table().pointer(17, PRESET).unwrap().store(w.dry.as_ptr() as usize, Relaxed);
        w.table().word(17, SKY).unwrap().store(OWN_SKY, Relaxed);
        assert_eq!((w.update(17, -1, 0.0), w.cured(17, RAIN)), (GIVEN, true));
        assert_eq!((w.update(0, -1, 0.0), w.cured(17, RAIN)), (DRY, false));
    }

    #[test]
    fn a_scene_held_still_never_brings_our_amount_back_for_good() {
        let mut w = World::new("rain");
        assert_eq!(w.update(17, 0, 0.0), GIVEN);
        // (The title holds the scene still: it copies the override.)
        w.set(T.rain_kept, w.at(T.rain).load(Relaxed));
        assert_eq!((w.update(17, 0, 0.5), w.override_()), (GIVEN, [0.375, 0.375]));
        // (And lets go: the copy goes back into the override.)
        w.set(T.rain, w.at(T.rain_kept).load(Relaxed));
        w.set(T.rain_kept, NOT_SET.to_bits());
        assert_eq!((w.update(17, 0, 0.75), w.override_()), (GIVEN, [0.1875, NOT_SET]));
        w.set(T.rain_kept, w.at(T.rain).load(Relaxed));
        w.set(T.mission, 1);
        assert_eq!((w.update(17, 0, 0.75), w.override_()), (MISSION, [NOT_SET; 2]));
    }

    #[test]
    fn a_table_that_moves_or_is_filled_anew_gets_nothing_of_the_old_one() {
        let mut w = World::new("rain");
        assert_eq!((w.update(18, -1, 0.0), w.cured(18, RAIN)), (GIVEN, true));
        // (Filled anew in place: fewer kinds for a moment, then all.)
        for (count, why) in [(18, NO_TABLE), (4, NO_TABLE)] {
            w.set(T.count, count);
            assert_eq!((w.update(17, -1, 0.0), w.cured(18, RAIN), w.override_()), (why, true, [NOT_SET; 2]));
        }
        w.set(T.count, 19);
        assert_eq!((w.update(0, -1, 0.0), w.cured(18, RAIN)), (DRY, false));
        // (Another table: the old one is not touched any more.)
        assert_eq!((w.update(18, -1, 0.0), w.cured(18, RAIN)), (GIVEN, true));
        let other = World::new("rain");
        w.image[T.kinds / 8].store(other.records.as_ptr() as u64, Relaxed);
        assert_eq!((w.update(0, -1, 0.0), w.override_(), w.state.ours), (DRY, [NOT_SET; 2], [None; 2]));
        assert!(w.cured(18, RAIN) && !other.cured(18, RAIN));
    }

    #[test]
    fn another_kind_in_the_same_place_is_not_put_back() {
        let mut w = World::new("rain");
        assert_eq!(w.update(17, -1, 0.0), GIVEN);
        w.name.store(joaat("sunny"), Relaxed);
        // (A kind that names itself otherwise, with a preset that rains: taken as the title has it.)
        assert_eq!(w.update(17, -1, 0.0), GIVEN);
        assert_eq!((w.preset(17), w.state.ours), (w.wet.as_ptr() as usize, [None; 2]));
    }

    #[test]
    fn addresses_that_lead_nowhere_are_not_followed() {
        use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_NOACCESS, VirtualAlloc, VirtualFree};
        // SAFETY: pages of this test alone.
        let page = |how| unsafe { VirtualAlloc(std::ptr::null(), 4096, how, PAGE_NOACCESS) } as usize;
        let (kept, shut) = (page(MEM_RESERVE), page(MEM_RESERVE | MEM_COMMIT));
        assert!(kept != 0 && shut != 0);
        for nowhere in [0x10, 0x1_0002, usize::MAX - 3, kept, shut] {
            for field in [PRESET, NAMED] {
                let mut w = World::new("rain");
                w.table().pointer(17, field).unwrap().store(nowhere, Relaxed);
                let line = w.line(17, -1, 0.0, true).unwrap();
                assert!(line.starts_with("kind 17 not there; next none;") && line.contains(NO_RECORD), "{nowhere:#x} {line}");
                assert_eq!((w.override_(), w.preset(17) == nowhere, w.sky(17)), ([NOT_SET; 2], field == PRESET, OWN_SKY));
            }
            let mut w = World::new("rain");
            w.image[T.kinds / 8].store(nowhere as u64, Relaxed);
            assert_eq!((w.update(17, -1, 0.0), w.override_()), (NO_TABLE, [NOT_SET; 2]));
        }
        // (Kinds out of the table, and an image that is not there.)
        let mut w = World::new("rain");
        assert_eq!([w.update(19, -1, 0.0), w.update(-7, -1, 0.0), w.update(17, 400, 0.5)], [NO_RECORD; 3]);
        assert!(!w.cured(17, RAIN) && !hooked(&T, 0));
        // SAFETY: as above, no longer used.
        unsafe { (VirtualFree(kept as *mut _, 0, MEM_RELEASE), VirtualFree(shut as *mut _, 0, MEM_RELEASE)) };
    }

    #[test]
    fn with_the_setting_off_the_line_is_written_and_nothing_else() {
        let mut w = World::new("heavyrain");
        w.table().word(18, SKY + 4 * 7).unwrap().store(joaat("w_mod_precip_80_heavyrain"), Relaxed);
        w.set(T.shown[1], 0.5f32.to_bits());
        assert_eq!(
            w.line(17, 18, 0.25, false).unwrap(),
            "kind 17 0x7d710bf6 rain 0.00 now 0.00; next 18 0x7d710bf6 rain 0.00 now 0.00, modifier heavy 0.8; share 0.25; override -1.00 \
             now -1.00; held back: rain_fix is not set; the title has rain 0.00 cover 0.50 strength 0.00 wet 0.00 puddles 0.00"
        );
        assert!(!w.cured(17, THUNDERSTORM) && !w.cured(18, THUNDERSTORM) && w.override_() == [NOT_SET; 2]);
    }

    #[test]
    fn the_line_comes_when_the_kinds_change_and_at_most_once_a_second() {
        let mut w = World::new("rain");
        let line = w.line(17, 17, 0.0, true).unwrap();
        let wanted = "kind 17 0x54a69840 rain 0.00 now 0.75 by kind 8 0x00000bad; next the same; share 0.00; override -1.00 now 0.75; rain is given;";
        assert!(line.starts_with(wanted), "{line}");
        assert_eq!(w.line(17, 17, 0.5, true), None);
        let line = w.line(17, 0, 0.5, true).unwrap();
        assert!(line.contains("; next 0 0x00000000 rain 0.00 now 0.00; share 0.50; override -1.00 now 0.38;"), "{line}");
        // (Another change at once waits; the half minute is for the flag.)
        let line = |w: &mut World, again| w.state.line(None, Blend { from: 1, to: 1, share: 0.0 }, DRY, 0, [0.0; 5], again);
        assert_eq!((line(&mut w, false), line(&mut w, true)), (None, None));
        w.state.said = w.state.said.map(|s| (s.0, Instant::now() - Duration::from_secs(31)));
        assert!(line(&mut w, false).is_some());
        w.state.said = w.state.said.map(|s| (s.0, Instant::now() - Duration::from_secs(31)));
        assert_eq!((line(&mut w, false), line(&mut w, true).is_some()), (None, true));
    }

    #[test]
    fn windows_is_asked_about_memory_only_at_first() {
        let mut w = World::new("rain");
        w.update(17, 18, 0.5);
        let asked = ASKED.get();
        assert!(asked > 0);
        for i in 0..200 {
            assert_eq!(w.update(17, 18, i as f32 / 200.0), GIVEN);
        }
        // (`update` itself does not ask; the test's own looks at the records would.)
        assert_eq!(ASKED.get(), asked);
        let scenes = Box::new([AtomicU32::new(64), AtomicU32::new(0)]);
        w.image[T.scenes / 8].store(scenes.as_ptr() as u64, Relaxed);
        assert_eq!(w.update(17, 18, 0.5), GIVEN);
        assert!(ASKED.get() > asked);
    }
}
