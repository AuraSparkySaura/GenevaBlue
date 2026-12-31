//! geneva (13 Dec 2026): what the player is in, read from the title's own memory: on foot, or which
//! class of vehicle. The places and the steps are those of the title's own lookup (title+0x4DD7510
//! and +0x4DD7540, called with the handle of the character at title+0xAB56E38); every one was checked
//! in the image.
//!
//! The reads go through the kernel: a pointer that went stale between two of them is an answer of "not
//! known", never a fault. The title is only read.

use std::ffi::c_void;
use std::sync::OnceLock;

use crate::modules::files::host;

/// The title's globals, as offsets in its image, for one build of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Places {
    /// The player's character.
    pub character: usize,
    /// Characters' components: how many columns the table has, the table, and the pools by component.
    pub columns: usize,
    pub table: usize,
    pub pools: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum In {
    OnFoot,
    /// The vehicle's class: 0 car, 1 plane, 5 helicopter, 9 boat; others as they are.
    Vehicle(u8),
}

/// Classes that fly: the title's own group (mask 0x62 at title+0x80CE8).
pub fn flies(class: u8) -> bool {
    matches!(class, 1 | 5 | 6)
}

const VEHICLE: u8 = 2;
const CHARACTER: u8 = 3;
/// The column of the component that holds the vehicle, and the pool of that component.
const COLUMN: u32 = 0x47;
const POOL: usize = 0x470;

static FROM: OnceLock<(usize, Places)> = OnceLock::new();

/// `base`: where the title's image lies.
pub fn start(base: usize, places: Places) {
    let _ = FROM.set((base, places));
}

/// Some bytes of this process, if they can be read.
fn read<const N: usize>(at: usize) -> Option<[u8; N]> {
    if at == 0 {
        return None;
    }
    let mut out = [0u8; N];
    let mut done = 0usize;
    let this = host!("kernel32.dll", "GetCurrentProcess": extern "system" fn() -> *mut c_void)();
    let copy = host!("kernel32.dll", "ReadProcessMemory": extern "system" fn(*mut c_void, *const c_void, *mut c_void, usize, *mut usize) -> i32);
    (copy(this, at as *const c_void, out.as_mut_ptr().cast(), N, &mut done) != 0 && done == N).then_some(out)
}

fn byte(at: usize) -> Option<u8> {
    read::<1>(at).map(|b| b[0])
}

fn word(at: usize) -> Option<u32> {
    read(at).map(u32::from_le_bytes)
}

fn long(at: usize) -> Option<usize> {
    read(at).map(|b| u64::from_le_bytes(b) as usize)
}

/// What the player is in now; `None`: not known (no character yet, or it changed under the reads).
pub fn now() -> Option<In> {
    let &(base, places) = FROM.get()?;
    inside(base, &places)
}

fn inside(base: usize, p: &Places) -> Option<In> {
    let owner = base.checked_add(p.character)?;
    let character = long(owner)?;
    if character == 0 || byte(character.checked_add(0x30)?)? != CHARACTER {
        return None;
    }
    let handle_at = character.checked_add(0x9c)?;
    let handle = word(handle_at)?;
    if handle >> 17 & 31 != u32::from(CHARACTER) { return None; }
    let columns = word(base.checked_add(p.columns)?)?;
    if columns <= COLUMN { return None; }
    let cell = (handle & 0x1ffff).checked_mul(columns)?.checked_add(COLUMN)?;
    let table = long(base.checked_add(p.table)?)?;
    if table == 0 { return None; }
    let slot_at = table.checked_add((cell as usize).checked_mul(2)?)?;
    let slot = u16::from_le_bytes(read(slot_at)?);
    let answer = if slot == u16::MAX {
        In::OnFoot
    } else {
        let pools = long(base.checked_add(p.pools)?)?;
        if pools == 0 { return None; }
        let pool = pools.checked_add(POOL)?;
        let start = long(pool)?;
        let stride = long(pool.checked_add(8)?)?;
        // The last field read is a pointer at offset 0x898.
        if start == 0 || stride < 0x8a0 { return None; }
        let component = start.checked_add(usize::from(slot).checked_mul(stride)?)?;
        if byte(component.checked_add(0x10)?)? & 0x20 == 0 {
            In::OnFoot
        } else {
            let vehicle = long(component.checked_add(0x898)?)?;
            if vehicle == 0 {
                In::OnFoot
            } else {
                if byte(vehicle.checked_add(0x30)?)? != VEHICLE { return None; }
                In::Vehicle(byte(vehicle.checked_add(0xfa)?)?)
            }
        }
    };
    // All outcomes, including an empty component, must refer to the
    // same character and slot that began this lookup.
    (long(owner)? == character && word(handle_at)? == handle
        && long(base.checked_add(p.table)?)? == table
        && u16::from_le_bytes(read(slot_at)?) == slot).then_some(answer)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLACES: Places = Places { character: 0, columns: 8, table: 16, pools: 24 };

    /// The title's memory as far as the lookup goes, for a character of index 5 with the component in slot 2.
    struct Made {
        globals: [u64; 4],
        character: Vec<u8>,
        table: Vec<u16>,
        pools: Vec<u8>,
        components: Vec<u8>,
        vehicle: Vec<u8>,
    }

    impl Made {
        fn new() -> Box<Made> {
            let mut m = Box::new(Made {
                globals: [0; 4],
                character: vec![0; 0x200],
                table: vec![u16::MAX; 0x400],
                pools: vec![0; 0x500],
                components: vec![0; 3 * 0x900],
                vehicle: vec![0; 0x200],
            });
            m.character[0x30] = 3;
            m.character[0x9C..0xA0].copy_from_slice(&(5u32 | 3 << 17 | 9 << 22).to_le_bytes());
            m.vehicle[0x30] = 2;
            m.table[5 * 0x80 + 0x47] = 2;
            let at = m.components.as_ptr() as u64;
            m.pools[0x470..0x478].copy_from_slice(&at.to_le_bytes());
            m.pools[0x478..0x480].copy_from_slice(&0x900u64.to_le_bytes());
            let v = m.vehicle.as_ptr() as u64;
            m.components[2 * 0x900 + 0x898..2 * 0x900 + 0x8A0].copy_from_slice(&v.to_le_bytes());
            m.components[2 * 0x900 + 0x10] = 0x20;
            m.globals = [m.character.as_ptr() as u64, 0x80, m.table.as_ptr() as u64, m.pools.as_ptr() as u64];
            m
        }

        fn ask(&self) -> Option<In> {
            inside(self.globals.as_ptr() as usize, &PLACES)
        }
    }

    #[test]
    fn a_vehicle_is_told_by_its_class() {
        let mut m = Made::new();
        for class in [0, 1, 5, 9] {
            m.vehicle[0xFA] = class;
            assert_eq!(m.ask(), Some(In::Vehicle(class)));
        }
        assert_eq!([0, 1, 5, 6, 9].map(flies), [false, true, true, true, false]);
    }

    #[test]
    fn on_foot_in_each_way_the_title_says_it() {
        let mut m = Made::new();
        m.components[2 * 0x900 + 0x10] = 0xDF;
        assert_eq!(m.ask(), Some(In::OnFoot));
        let mut m = Made::new();
        m.table[5 * 0x80 + 0x47] = u16::MAX;
        assert_eq!(m.ask(), Some(In::OnFoot));
        let mut m = Made::new();
        m.components[2 * 0x900 + 0x898..2 * 0x900 + 0x8A0].fill(0);
        assert_eq!(m.ask(), Some(In::OnFoot));
    }

    #[test]
    fn what_is_not_there_is_not_known() {
        let mut m = Made::new();
        m.globals[0] = 0;
        assert_eq!(m.ask(), None);
        m.globals[0] = 0x10; // no memory there
        assert_eq!(m.ask(), None);
        let mut m = Made::new();
        m.character[0x30] = 4;
        assert_eq!(m.ask(), None);
        let mut m = Made::new();
        m.globals[3] = 0x7FFF_0000_0000;
        assert_eq!(m.ask(), None);
        let mut m = Made::new();
        m.vehicle[0x30] = 1;
        assert_eq!(m.ask(), None);
    }

    #[test]
    fn invalid_offsets_and_component_extents_are_unknown() {
        let mut m = Made::new();
        assert_eq!(inside(usize::MAX, &Places { character: 1, ..PLACES }), None);
        m.globals[0] = u64::MAX;
        assert_eq!(m.ask(), None);
        for columns in [0, COLUMN, u32::MAX] {
            let mut m = Made::new();
            m.globals[1] = u64::from(columns);
            assert_eq!(m.ask(), None);
        }
        for stride in [0, 0x898, u64::MAX] {
            let mut m = Made::new();
            m.pools[0x478..0x480].copy_from_slice(&stride.to_le_bytes());
            assert_eq!(m.ask(), None);
        }
    }

    #[test]
    fn concurrent_players_use_their_own_tables() {
        std::thread::scope(|scope| {
            for class in 0..8 {
                scope.spawn(move || {
                    let mut m = Made::new();
                    m.vehicle[0xfa] = class;
                    for _ in 0..100 { assert_eq!(m.ask(), Some(In::Vehicle(class))); }
                });
            }
        });
    }
}
