//! geneva (26 Dec 2026): a plane's keys as in most games on a PC: W nose up,
//! S nose down, Left Shift more throttle, Left Ctrl less. RICO's list has Shift and Ctrl on the nose and
//! W and S on the throttle, and each of the four does much else elsewhere, so they are exchanged where
//! the host's keys come in, and only in a plane, with no menu and no map open. A helicopter keeps the
//! list's keys (W would fly it backwards). F7, which RICO leaves alone, changes it for what the player
//! sits in, for this run. The prompts follow: `rico::keyboard_events::worn`.

use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Mutex, PoisonError};

use crate::player::In;

const F7: u8 = 0x76;
/// Left Shift and Left Ctrl.
const PAIRS: [(u8, u8); 2] = [(b'W', 0xA0), (b'S', 0xA2)];

fn other(vk: u8) -> Option<u8> {
    PAIRS.iter().find_map(|&(a, b)| match vk {
        k if k == a => Some(b),
        k if k == b => Some(a),
        _ => None,
    })
}

/// What the player flies: 0 a plane (or an airship), 1 a helicopter.
fn craft(seat: In) -> Option<usize> {
    match seat {
        In::Vehicle(5) => Some(1),
        In::Vehicle(class) if crate::player::flies(class) => Some(0),
        _ => None,
    }
}

#[derive(Default)]
struct Exchange {
    /// The four keys that are held, each with what it was taken for as it went down: one held while the
    /// exchange begins or ends stays what it was until it is let go.
    held: Vec<(u8, u8)>,
    craft: Option<usize>,
    f7: bool,
    turned: [bool; 2],
}

impl Exchange {
    fn of(&mut self, keys: Vec<u8>, on: bool) -> Vec<u8> {
        self.held.retain(|(key, _)| keys.contains(key));
        keys.into_iter()
            .map(|key| {
                let Some(other) = other(key) else { return key };
                if let Some(&(_, taken)) = self.held.iter().find(|(held, _)| *held == key) {
                    return taken;
                }
                let taken = if on { other } else { key };
                self.held.push((key, taken));
                taken
            })
            .collect()
    }

    /// Whether the exchange is on in what the player flies: a plane's unless F7 turned it off, a
    /// helicopter's only if F7 turned it on.
    fn on(&self) -> bool {
        self.craft.is_some_and(|craft| (craft == 0) != self.turned[craft])
    }

    /// `seat`: what the player is in, `None` where that is not known (then: as before).
    fn poll(&mut self, keys: Vec<u8>, seat: Option<In>, menu: bool) -> (Vec<u8>, bool) {
        if let Some(seat) = seat {
            self.craft = craft(seat);
        }
        let f7 = keys.contains(&F7);
        if f7 && !self.f7 && !menu
            && let Some(craft) = self.craft
        {
            self.turned[craft] = !self.turned[craft];
            tracing::info!(on = self.on(), helicopter = craft == 1, "input: F7: W and S on the nose, Shift and Ctrl on the throttle");
        }
        self.f7 = f7;
        let on = self.on() && !menu;
        (self.of(keys, on), on)
    }
}

/// The player sat in a plane or a helicopter at the last poll.
static FLYING: AtomicBool = AtomicBool::new(false);

/// Whether F7 is the flying keys' now, and not the size of the picture inside.
pub(super) fn flying() -> bool {
    FLYING.load(Relaxed)
}

/// The virtual keys held on the host's keyboard, as the title is to get them.
pub(super) fn keys(keys: Vec<u8>) -> Vec<u8> {
    static STATE: Mutex<Option<Exchange>> = Mutex::new(None);
    static WAS: AtomicBool = AtomicBool::new(false);
    if !rico::enabled() {
        return keys;
    }
    let menu = rico::keyboard_events::IN_MENU.load(Relaxed) || rico::keyboard_events::IN_MAP.load(Relaxed);
    let mut state = STATE.lock().unwrap_or_else(PoisonError::into_inner);
    let state = state.get_or_insert_with(Exchange::default);
    let (keys, on) = state.poll(keys, crate::player::now(), menu);
    FLYING.store(state.craft.is_some(), Relaxed);
    if WAS.swap(on, Relaxed) != on {
        rico::keyboard_events::set_flight_keys(on);
    }
    keys
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHIFT: u8 = 0xA0;
    const CTRL: u8 = 0xA2;
    const PLANE: Option<In> = Some(In::Vehicle(1));

    #[test]
    fn in_a_plane_w_and_s_are_the_nose_and_shift_and_ctrl_the_throttle() {
        let mut x = Exchange::default();
        for (pressed, given) in [(b'W', SHIFT), (b'S', CTRL), (SHIFT, b'W'), (CTRL, b'S'), (b'A', b'A'), (b'Z', b'Z')] {
            assert_eq!(x.poll(vec![pressed], PLANE, false), (vec![given], true), "{pressed:#x}");
            x.poll(vec![], PLANE, false);
        }
        assert_eq!(x.poll(vec![b'W', SHIFT], PLANE, false).0, vec![SHIFT, b'W'], "both at once");
    }

    #[test]
    fn on_foot_in_a_car_in_a_helicopter_and_in_menus_nothing_is_exchanged() {
        for seat in [In::OnFoot, In::Vehicle(0), In::Vehicle(9), In::Vehicle(5)] {
            let mut x = Exchange::default();
            assert_eq!(x.poll(vec![b'W', CTRL], Some(seat), false), (vec![b'W', CTRL], false), "{seat:?}");
        }
        let mut x = Exchange::default();
        assert_eq!(x.poll(vec![b'W'], PLANE, true), (vec![b'W'], false), "a menu over the flight");
    }

    #[test]
    fn a_held_key_stays_what_it_was_until_it_is_let_go() {
        let mut x = Exchange::default();
        assert_eq!(x.poll(vec![b'W'], Some(In::OnFoot), false).0, vec![b'W']);
        assert_eq!(x.poll(vec![b'W'], PLANE, false).0, vec![b'W'], "held since before the plane");
        x.poll(vec![], PLANE, false);
        assert_eq!(x.poll(vec![b'W'], PLANE, false).0, vec![SHIFT]);
        assert_eq!(x.poll(vec![b'W'], None, false).0, vec![SHIFT], "the seat not known for a moment");
        assert_eq!(x.poll(vec![b'W'], Some(In::OnFoot), false).0, vec![SHIFT], "held as they jump out");
        x.poll(vec![], Some(In::OnFoot), false);
        assert_eq!(x.poll(vec![b'W'], Some(In::OnFoot), false).0, vec![b'W']);
    }

    #[test]
    fn f7_changes_it_for_what_the_player_sits_in() {
        let mut x = Exchange::default();
        let press = |x: &mut Exchange, seat| {
            x.poll(vec![F7], seat, false);
            x.poll(vec![F7], seat, false);
            x.poll(vec![], seat, false);
        };
        let heli = Some(In::Vehicle(5));
        press(&mut x, PLANE);
        assert!(!x.poll(vec![], PLANE, false).1);
        assert!(!x.poll(vec![], heli, false).1);
        press(&mut x, heli);
        assert!(x.poll(vec![], heli, false).1);
        press(&mut x, PLANE);
        assert!(x.poll(vec![], PLANE, false).1);
        press(&mut x, Some(In::OnFoot));
        assert!(x.poll(vec![], PLANE, false).1, "on foot it changes nothing");
    }
}
