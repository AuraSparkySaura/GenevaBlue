//! geneva (27 Dec 2026): places in single programs where a value of the title's own makes room for one of the layer's.
//!
//! A picture fix that needs a few values changed in the middle of a long program does not need the program written
//! anew: the translator does it on its way, from the title's own code, for every form of the program alike (wide,
//! narrow, with sound numbers). The places are offsets in the console code of the one build each program's hash names;
//! the title is never updated, so they hold for good. A place a change needs that is not there refuses the program
//! ([`MISPLACED`]); where the one it begins at is never passed, the program stays as the title has it.
//!
//! **Rooms without rays.** `b48d48f8304e5bd3` and `06bb6e728c7c99bf` say what a ray of the light, and one of the
//! reflections, brings back when it hits nothing. Where no ray is traced all of them miss, and a room then got one of
//! two wrong answers: its walls the light their own cells hold, which only rays fill (none), and what mirrors, the
//! whole open sky: black walls around a white floor. Both programs know a surface in a room by the title's own mark.
//! There they now take a share of the open sky, the same for both (the layer's setting `room_light`,
//! [`USER_ROOM_LIGHT`]). At night a share of the sky is nothing, so the same number is also the least light a room has,
//! in the picture's own scale (light times the camera's exposure, which both apply last): only what is missing is
//! added, so by day nothing changes. From above comes a little more than from below, and a mirror gets 0.4 of it.
//! With no `room_light` the number is negative and both do as the title's own do.
//!
//! **Wires.** `d42a2d8a9d2c954a` draws power lines as ribbons a little wider than the wire, every pixel the ribbon
//! touches (`arc_wire_coverage`), and drops part of them by a noise over the screen, which the console's own upscaler
//! smooths into a thin line. Another upscaler keeps such dots as dots. Here the pixels within half a pixel of the wire's
//! middle stay (within its true radius, where that is more): one unbroken line, of about the strength of the title's. The
//! share the title keeps still thins it out by the same noise, so that far wires fade where the title's do, and a wire
//! much thinner than a pixel is thinned a little more, or it came out as dark as a thick one.
//!
//! **Screens.** What shines by itself, a sign, a window or the screen of the phone in a hand, is drawn by the one family
//! in [`LIT`], as so much light of its own; the camera then closes by day, and a phone held in the sun is a black
//! rectangle. The phone's screen is known by its picture: the title's interface draws it, 512 by 1024 with a single
//! level, where the picture of every other lit thing has a chain of levels. Such a screen shines at least so that, after
//! the camera, [`SCREEN`] of its picture's own colour is left. Everything else keeps its value bit for bit.
//!
//! **Fringes.** `117143a278e9a631` finds how much of the sky a pixel sees, and from which side, by a few looks over the
//! depth picture in directions a noise chooses; the frames before it then smooth that out. Beside a car or a person that
//! moves there is no frame before: the noise stood there as a dark ragged fringe, at half the console's picture size much
//! more so. Here a pixel and its four neighbours over the corners look in five different fifths of all directions
//! ([`Lower::fifth`]), and each then takes the mean of the five, those at another depth left out ([`Lower::cross`]): the
//! same number of looks, and about a fifth of the noise in the first frame already.

use super::{Attr, Bin, Cast, Lower, Reg, RootType, V, Val, Why, pred};
use crate::emit::by_hash::current_hash;
use crate::emit::shader::USER_ROOM_LIGHT;
use crate::gfx10::Fields;
use crate::ir::Value;
use crate::native::{ResourceType, UsedResource};

/// What a ray of the light that hits nothing gives a surface.
const WALLS: u64 = 0xb48d_48f8_304e_5bd3;
/// The same of a reflection's ray.
const MIRROR: u64 = 0x06bb_6e72_8c7c_99bf;
const WIRES: u64 = 0xd42a_2d8a_9d2c_954a;
/// How much of the sky a pixel sees, out of the depth picture.
const CONES: u64 = 0x1171_43a2_78e9_a631;

/// What draws lit things: the program, where it has made the three colours of their light (the instruction and the VGPR it
/// writes), and where it reads the picture that light is made of (the sample and the first of its three VGPRs; two
/// pictures where one goes over into the other).
#[allow(clippy::type_complexity)]
const LIT: [(u64, [(usize, u8); 3], &[(usize, u8)]); 27] = [
    (0x0629_9eb2_cb91_ad6f, [(0xb2c, 22), (0xb28, 20), (0xb24, 23)], &[(0x650, 42)]),
    (0x076d_a542_c20f_01b2, [(0xb84, 23), (0xc2c, 20), (0xc1c, 21)], &[(0x66c, 42)]),
    (0x2dee_c721_a63f_e8a5, [(0x3b64, 10), (0x3b50, 11), (0x3b94, 12)], &[(0x6f4, 44)]),
    (0x34f7_83ab_b39d_3bea, [(0x1388, 13), (0x138c, 15), (0x1390, 16)], &[(0xef8, 42)]),
    (0x35b8_05a0_42cf_5b81, [(0x11d8, 20), (0x11e8, 19), (0x123c, 18)], &[(0x70c, 50)]),
    (0x392d_4cfc_07e9_e8ee, [(0xc1c, 6), (0xd08, 20), (0xd1c, 21)], &[(0x754, 45)]),
    (0x50a3_25a7_0958_4876, [(0xb2c, 22), (0xb28, 20), (0xb24, 23)], &[(0x650, 42)]),
    (0x64e3_fe85_56c8_8111, [(0xa54, 26), (0xa64, 23), (0xa58, 25)], &[(0x854, 45)]),
    (0x683a_5b55_d174_0f38, [(0x9d8, 23), (0xa1c, 24), (0x9dc, 22)], &[(0x7d4, 48)]),
    (0x68cf_7088_c42f_c83f, [(0xc50, 21), (0xc54, 23), (0xc64, 20)], &[(0x6a4, 42)]),
    (0x6aea_ab05_5afc_4bff, [(0xeec, 15), (0xf00, 16), (0xf04, 8)], &[(0xa2c, 42)]),
    (0x721e_34f2_8f50_2f3b, [(0xe30, 19), (0xe40, 20), (0xe14, 22)], &[(0x88c, 47)]),
    (0x7fcf_aebb_1382_fdc9, [(0xa68, 16), (0xa6c, 17), (0xa70, 18)], &[(0x6c0, 39)]),
    (0x876d_b139_1f8f_0c2f, [(0xc1c, 6), (0xd08, 20), (0xd1c, 21)], &[(0x754, 45)]),
    (0x909d_7b7a_f414_d9e0, [(0xe30, 19), (0xe40, 20), (0xe14, 22)], &[(0x888, 47)]),
    (0x9485_e1e1_c66a_3180, [(0xcc4, 6), (0xdc4, 21), (0xdb0, 20)], &[(0x804, 43)]),
    (0x94d7_a40a_9fc3_1a11, [(0xb84, 23), (0xc2c, 20), (0xc1c, 21)], &[(0x66c, 42)]),
    (0x99d8_de14_bdb1_2a3a, [(0xce4, 6), (0xdd0, 20), (0xde4, 21)], &[(0x7f4, 47), (0x800, 50)]),
    (0xa00e_b2ac_0155_d05d, [(0xf14, 15), (0xf54, 16), (0xf5c, 8)], &[(0xa1c, 43), (0xa28, 47)]),
    (0xa5fa_c4ed_6911_622a, [(0xc6c, 21), (0xc40, 22), (0xc5c, 20)], &[(0x6ac, 42)]),
    (0xa911_750f_0ec1_9cca, [(0xc6c, 21), (0xc40, 22), (0xc5c, 20)], &[(0x6ac, 42)]),
    (0xbd9e_39af_bd1b_3d07, [(0xcf4, 6), (0xde4, 19), (0xdf4, 20)], &[(0x840, 42)]),
    (0xbed1_acf8_9bfe_d46a, [(0xe50, 19), (0xe60, 20), (0xe34, 22)], &[(0x874, 48), (0x880, 53)]),
    (0xbf50_707c_694a_526d, [(0x9d8, 23), (0xa1c, 24), (0x9dc, 22)], &[(0x7d4, 48)]),
    (0xc26d_76ef_429e_ca2c, [(0xc6c, 20), (0xc80, 21), (0xc54, 22)], &[(0x694, 46), (0x6a0, 49)]),
    (0xea0f_7297_47a2_8d27, [(0xd98, 6), (0xdcc, 18), (0xda8, 20)], &[(0x864, 45), (0x870, 48)]),
    (0xf9ed_257a_001b_6514, [(0xd6c, 6), (0xe34, 21), (0xe4c, 20)], &[(0x6cc, 47)]),
];
/// The share of its picture's colour a screen shows at least.
const SCREEN: f32 = 0.75;
/// The camera's exposure, a picture of one texel: its entry in the view table of the frame, and that table's user data.
const EXPOSURE: u32 = 138;
const FRAME: u8 = 8;

const MISPLACED: Why = "a place this program is changed at (emit/touch.rs) is not there";

/// What the changes of this file have program `hash` read beside what the console's layout says it does, out of `slots`
/// ([`crate::emit::HostShader::slot_views`]): the host makes it ready for a draw as it does the program's own.
pub fn read_beside(hash: &str, slots: &[(u8, u32)], used: &mut Vec<UsedResource>) {
    if !u64::from_str_radix(hash, 16).is_ok_and(|h| LIT.iter().any(|lit| lit.0 == h)) {
        return;
    }
    for &(slot, entry) in slots.iter().filter(|s| s.1 == EXPOSURE) {
        let table_offset_dwords = 8 * entry;
        if !used.iter().any(|u| u.root == RootType::Table && u.slot == slot && u.table_offset_dwords == table_offset_dwords) {
            used.push(UsedResource {
                kind: ResourceType::Srv,
                root: RootType::Table,
                table_offset_dwords,
                lower_bound: 0,
                stride: 0,
                dwords: 8,
                user_data: 0,
                slot,
            });
        }
    }
}

/// A register as an instruction finds it, or as it leaves it.
#[derive(Clone, Copy)]
enum At {
    Read(usize, Reg),
    Written(usize, Reg),
}

impl<'a> Lower<'a> {
    /// Before (`after` not set) or after the instruction at `offset` of the program in hand.
    pub(super) fn touch(&mut self, offset: usize, after: bool) -> Result<(), Why> {
        use At::{Read, Written};
        use Reg::{S, V};
        match (current_hash(), offset, after) {
            // light = grid + blend * (sky * tint * shelter - grid): in a room the blend is the share, and no shelter counts.
            (WALLS, 0x1ee4, true) => {
                let (share, go) = self.room(Written(0x360, V(13)))?;
                self.replace(Written(0x1ee4, V(18)), |l, blend| l.s.m.select(l.cur, go, share, blend))?;
            }
            (WALLS, 0x6a44, false) => {
                let (_, go) = self.room(Written(0x360, V(13)))?;
                let shelter = self.value(Read(0x6a44, V(15)))?;
                self.held = Some((shelter, self.vals.get(&shelter).copied(), self.floats.get(&shelter).copied()));
                self.replace(Read(0x6a44, V(15)), |l, shelter| {
                    let one = l.s.m.f32(1f32.to_bits());
                    l.s.m.select(l.cur, go, one, shelter)
                })?;
            }
            // (Only the three sums between take it: what joins the register behind them has the title's own.)
            (WALLS, 0x6a54, true) => {
                let (v, val, float) = self.held.take().ok_or(MISPLACED)?;
                match val {
                    Some(val) => self.vals.insert(v, val),
                    None => self.vals.remove(&v),
                };
                match float {
                    Some(float) => self.floats.insert(v, float),
                    None => self.floats.remove(&v),
                };
            }
            (WALLS, 0x81f0, true) => {
                let up = self.float_at(Read(0x1f50, V(7)))?;
                let (third, one) = (self.s.m.f32(0.35f32.to_bits()), self.s.m.f32(1f32.to_bits()));
                let c = self.cur;
                let up = self.s.m.bin(c, Bin::Mul, up, third);
                let up = self.s.m.bin(c, Bin::Add, up, one);
                self.least(up, Written(0x360, V(13)), [Written(0x81e8, V(6)), Written(0x81ec, V(5)), Written(0x81f0, V(4))])?;
            }
            // sky * lerp(1, tint, in a room): the tint is the room's share of it.
            (MIRROR, 0x3b2c, true) => {
                let (share, on) = self.share();
                let one = self.s.m.f32(1f32.to_bits());
                let share = self.s.m.select(self.cur, on, share, one);
                for n in 12..15 {
                    self.replace(Written(0x3b2c, S(n)), |l, tint| l.s.m.bin(l.cur, Bin::Mul, tint, share))?;
                }
            }
            (MIRROR, 0x5944, true) => {
                let less = self.s.m.f32(0.4f32.to_bits());
                self.least(less, Read(0x3b50, V(9)), [Written(0x593c, V(4)), Written(0x5940, V(5)), Written(0x5944, V(6))])?;
            }
            (WIRES, 0x98, true) => self.wire()?,
            // The two numbers of the noise, 0.5 to 255.5, that say where a pixel looks.
            (CONES, 0x420, true) => self.fifth(Written(0x420, V(17)), [0.4, 0.8], 1.6)?,
            (CONES, 0x430, true) => self.fifth(Written(0x430, V(27)), [0.8, 0.4], 0.8)?,
            (CONES, 0x1658, false) => self.cross([Read(0x1668, V(14)), Read(0x1660, V(12)), Read(0x1658, V(34))])?,
            _ => {}
        }
        // (Behind the last of the three colours, and so before the program asks whether the surface shines at all.)
        if after && let Some(lit) = LIT.iter().find(|lit| lit.0 == current_hash())
            && lit.1.iter().all(|made| made.0 <= offset)
            && lit.1.iter().any(|made| made.0 == offset)
        {
            self.screen(lit.1, lit.2)?;
        }
        Ok(())
    }

    fn value(&self, at: At) -> Result<Value, Why> {
        let (At::Read(offset, reg) | At::Written(offset, reg)) = at;
        let mut found = self.x.p.blocks.iter().flat_map(|b| &b.insts).filter(|i| i.machine.offset == offset);
        let (Some(inst), None) = (found.next(), found.next()) else { return Err(MISPLACED) };
        match at {
            At::Read(..) => inst.read(reg),
            At::Written(..) => inst.write(reg),
        }
        .ok_or(MISPLACED)
    }

    fn float_at(&mut self, at: At) -> Result<V, Why> {
        let v = self.value(at)?;
        self.float_of(v)
    }

    /// From here on `f` of what stands at `at` stands there.
    fn replace(&mut self, at: At, f: impl FnOnce(&mut Self, V) -> V) -> Result<(), Why> {
        let v = self.value(at)?;
        let was = self.float_of(v)?;
        let now = f(self, was);
        let word = self.as_int(now);
        self.vals.insert(v, Val::I32(word));
        self.floats.insert(v, now);
        Ok(())
    }

    /// The share of the open sky a room gets, and whether there is one.
    fn share(&mut self) -> (V, V) {
        let word = self.host_word(RootType::Other(USER_ROOM_LIGHT), 0, 0);
        let share = self.as_float(word);
        let none = self.s.m.f32(0);
        let on = self.s.m.cmp(self.cur, pred::OGE, share, none);
        (share, on)
    }

    /// That share, and whether the surface gets it: it is in a room (`mark`, the title's own, is above nought).
    fn room(&mut self, mark: At) -> Result<(V, V), Why> {
        let (share, on) = self.share();
        let mark = self.float_at(mark)?;
        let none = self.s.m.f32(0);
        let inside = self.s.m.cmp(self.cur, pred::OGT, mark, none);
        Ok((share, self.s.m.bin(self.cur, Bin::And, on, inside)))
    }

    /// The least light of a room, `much` of the share, put under the three colours `at`: the brightest of them is
    /// brought up to it and the others with it.
    fn least(&mut self, much: V, mark: At, at: [At; 3]) -> Result<(), Why> {
        let (share, on) = self.share();
        let mark = self.float_at(mark)?;
        let c = self.cur;
        let level = self.s.m.bin(c, Bin::Mul, much, share);
        let level = self.s.m.bin(c, Bin::Mul, level, mark);
        let [r, g, b] = [self.float_at(at[0])?, self.float_at(at[1])?, self.float_at(at[2])?];
        let most = self.binary(35, r, g);
        let most = self.binary(35, most, b);
        let missing = self.s.m.bin(c, Bin::Sub, level, most);
        let none = self.s.m.f32(0);
        let missing = self.binary(35, missing, none);
        let missing = self.s.m.select(c, on, missing, none);
        for place in at {
            self.replace(place, |l, x| l.s.m.bin(l.cur, Bin::Add, x, missing))?;
        }
        Ok(())
    }

    /// The light of a lit surface, its colours `made`, is at least [`SCREEN`] of its picture's colour over the camera's
    /// exposure, where one of its `pictures` is a screen's: 512 by 1024 texels in a single level. Where there is no
    /// exposure yet (a texel of nought) the light stays as it is.
    fn screen(&mut self, made: [(usize, u8); 3], pictures: &[(usize, u8)]) -> Result<(), Why> {
        let c = self.cur;
        let dims = self.s.m.named_struct("dx.types.Dimensions", vec![self.s.t.i32; 4]);
        let mut screens = Vec::with_capacity(pictures.len());
        for &(at, first) in pictures {
            let mut found = self.x.p.blocks.iter().enumerate().flat_map(|(b, x)| x.insts.iter().enumerate().map(move |(i, inst)| ((b, i), inst)));
            let (site, inst) = found.find(|f| f.1.machine.offset == at).ok_or(MISPLACED)?;
            if !matches!(inst.fields, Fields::Image { dim: 1, dmask: 7, .. }) {
                return Err(MISPLACED);
            }
            let src = self.descriptors.get(&(site, false)).copied().ok_or(MISPLACED)?;
            let picture = self.handle(site, src, false, (2, 0x409))?;
            let level = self.s.m.i32(0);
            let size = self.s.op(c, "getDimensions", Attr::ReadOnly, dims, 72, &[picture, level]);
            let is = [(0, 512), (1, 1024), (3, 1)].map(|(of, n)| {
                let (of, n) = (self.s.m.extract(c, size, of), self.s.m.i32(n));
                self.s.m.cmp(c, pred::EQ, of, n)
            });
            let on = self.s.m.bin(c, Bin::And, is[0], is[1]);
            screens.push((self.s.m.bin(c, Bin::And, on, is[2]), at, first));
        }
        let table = self.x.native.layout.iter().position(|p| p.root == RootType::Table && p.user_data == FRAME).ok_or(MISPLACED)?;
        let slot = if crate::emit::list_pairs() {
            let (base, entry) = (self.list_base(table)?, self.s.m.i32(8 * EXPOSURE));
            let byte = self.s.m.bin(c, Bin::Add, base, entry);
            self.list_entry(byte, false)
        } else {
            let Val::I32(base) = self.user(table, 0) else { return Err(MISPLACED) };
            let entry = self.s.m.i32(32 * EXPOSURE);
            let byte = self.s.m.bin(c, Bin::Add, base, entry);
            self.heap_slot(RootType::Table, byte, false)
        };
        self.slot_entries.insert((self.x.native.layout[table].slot, EXPOSURE));
        let camera = self.s.heap_handle(c, slot, false, false, (2, 0x409));
        let (nought, none) = (self.s.m.i32(0), self.s.m.undef(self.s.t.i32));
        let texel = [camera, nought, nought, nought, none, none, none, none];
        let texel = self.s.op(c, "textureLoad.f32", Attr::ReadOnly, self.s.t.res_ret, 66, &texel);
        let exposure = self.s.m.extract(c, texel, 0);
        let least = self.s.m.f32(2f32.powi(-30).to_bits());
        let there = self.s.m.cmp(c, pred::OGT, exposure, least);
        let share = self.s.m.f32(SCREEN.to_bits());
        let share = self.s.m.bin(c, Bin::SDiv, share, exposure);
        let zero = self.s.m.f32(0);
        let share = self.s.m.select(c, there, share, zero);
        for (k, (at, reg)) in made.into_iter().enumerate() {
            let mut colours = Vec::with_capacity(screens.len());
            for &(on, at, first) in &screens {
                colours.push((on, self.float_at(At::Written(at, Reg::V(first + k as u8)))?));
            }
            self.replace(At::Written(at, Reg::V(reg)), |l, light| {
                colours.into_iter().fold(light, |light, (on, colour)| {
                    let least = l.s.m.bin(l.cur, Bin::Mul, colour, share);
                    let most = l.binary(35, light, least);
                    l.s.m.select(l.cur, on, most, light)
                })
            })?;
        }
        Ok(())
    }

    /// A wire's pixel is dropped where the title's noise (v4) is above the share it keeps there (v7). The ribbon's own
    /// coordinate u (input row 6) runs from -0.5 to 0.5 across it, so |u| over its change from pixel to pixel is the
    /// distance from the middle in pixels, and the ribbon reaches r + 0.5 min(1, r) pixels to either side.
    fn wire(&mut self) -> Result<(), Why> {
        let (id, col) = self.find_input(6, 0).ok_or(MISPLACED)?;
        let Val::I32(u) = self.load_any_input(id, col) else { return Err(MISPLACED) };
        let u = self.as_float(u);
        let c = self.cur;
        let number = |l: &mut Self, x: f32| l.s.m.f32(x.to_bits());
        let (dx, dy) = (self.unary(83, u), self.unary(84, u));
        let (xx, yy) = (self.s.m.bin(c, Bin::Mul, dx, dx), self.s.m.bin(c, Bin::Mul, dy, dy));
        let change = self.s.m.bin(c, Bin::Add, xx, yy);
        let change = self.unary(24, change);
        let half = number(self, 0.5);
        let ribbon = self.s.m.bin(c, Bin::SDiv, half, change);
        let (thin, less) = (number(self, (2.0f64 / 3.0) as f32), number(self, -0.5));
        let thin = self.s.m.bin(c, Bin::Mul, ribbon, thin);
        let thick = self.s.m.bin(c, Bin::Add, ribbon, less);
        let radius = self.binary(35, thin, thick);
        let reach = self.binary(35, radius, half);
        let from_middle = self.unary(6, u);
        let from_middle = self.s.m.bin(c, Bin::SDiv, from_middle, change);
        let on_it = self.s.m.cmp(c, pred::OLT, from_middle, reach);
        // (Above every share there is, so that the title's own comparison drops it.)
        let never = number(self, 4.0);
        let part = self.s.m.bin(c, Bin::Add, radius, half);
        let one = number(self, 1.0);
        let part = self.binary(36, part, one);
        self.replace(At::Written(0x98, Reg::V(4)), |l, noise| l.s.m.select(l.cur, on_it, noise, never))?;
        self.replace(At::Written(0x4c, Reg::V(7)), |l, share| {
            let twice = l.s.m.bin(l.cur, Bin::Add, share, share);
            l.s.m.bin(l.cur, Bin::Mul, twice, part)
        })
    }

    /// A number of the noise at `at` becomes a fifth of its range, at a place that goes on by `step` fifths of a turn from
    /// pixel to pixel (x and y) and by `frame` from frame to frame: a pixel and the four over its corners have all five.
    fn fifth(&mut self, at: At, step: [f32; 2], frame: f32) -> Result<(), Why> {
        let number = |l: &mut Self, x: f32| l.s.m.f32(x.to_bits());
        // The pixel's place, and the frame's number of eight in bits 14 to 16.
        let mut place = Vec::with_capacity(3);
        for at in [At::Read(0x70, Reg::V(6)), At::Read(0x5c, Reg::V(3)), At::Written(0x204, Reg::S(0))] {
            let v = self.value(at)?;
            let v = self.i32_of(v)?;
            place.push(self.s.m.cast(self.cur, Cast::UiToFp, v, self.s.t.f32));
        }
        let (x, y) = (number(self, step[0]), number(self, step[1]));
        let turn = self.s.m.bin(self.cur, Bin::Mul, place[0], x);
        let turn = self.fmad(place[1], y, turn);
        let frame = number(self, frame / 65536.0);
        let turn = self.fmad(place[2], frame, turn);
        let (fifth, whole) = (number(self, 0.2 / 256.0), number(self, 256.0));
        self.replace(at, |l, noise| {
            let turn = l.fmad(noise, fifth, turn);
            let turn = l.unary(22, turn);
            l.s.m.bin(l.cur, Bin::Mul, turn, whole)
        })
    }

    /// The direction `cone` a pixel sees the sky in (its length says how much of it) becomes the mean of its own and those
    /// of its four neighbours over the corners, each weighed by how near its depth is. The group's memory holds, for its
    /// thread (x, y), the three numbers and the depth from dword 4 (8 x + y) on; over the group's edge the edge's own count.
    /// A pixel that sees nothing at all stays as it is.
    fn cross(&mut self, cone: [At; 3]) -> Result<(), Why> {
        let c = self.cur;
        let number = |l: &mut Self, x: f32| l.s.m.f32(x.to_bits());
        let [tx, ty] = [At::Read(0x24, Reg::V(0)), At::Read(0x3c, Reg::V(1))].map(|at| self.value(at).and_then(|v| self.i32_of(v)));
        let (tx, ty) = (tx?, ty?);
        let [none, one, two, three, last, back] = [0, 1, 2, 3, 7, u32::MAX].map(|n| self.s.m.i32(n));
        // The column beside: the one before in even rows, the one behind in odd ones.
        let odd = self.s.m.bin(c, Bin::And, ty, one);
        let side = self.s.m.bin(c, Bin::Shl, odd, one);
        let side = self.s.m.bin(c, Bin::Add, side, back);
        let beside = self.s.m.bin(c, Bin::Add, tx, side);
        let under = self.s.m.cmp(c, pred::SLT, beside, none);
        let beside = self.s.m.select(c, under, none, beside);
        let over = self.s.m.cmp(c, pred::SGT, beside, last);
        let beside = self.s.m.select(c, over, last, beside);
        let first = self.s.m.cmp(c, pred::EQ, ty, none);
        let above = self.s.m.bin(c, Bin::Add, ty, back);
        let above = self.s.m.select(c, first, none, above);
        let end = self.s.m.cmp(c, pred::EQ, ty, last);
        let below = self.s.m.bin(c, Bin::Add, ty, one);
        let below = self.s.m.select(c, end, last, below);
        let (own, beside) = (self.s.m.bin(c, Bin::Shl, tx, three), self.s.m.bin(c, Bin::Shl, beside, three));
        let held = |l: &mut Self, column: V, row: V, n: u32| {
            let thread = l.s.m.bin(c, Bin::Add, column, row);
            let at = l.s.m.bin(c, Bin::Shl, thread, two);
            let n = l.s.m.i32(n);
            let at = l.s.m.bin(c, Bin::Add, at, n);
            let lds = l.s.lds();
            let at = l.s.m.element(c, lds, at);
            let word = l.s.m.load(c, at);
            l.as_float(word)
        };
        let square = |l: &mut Self, v: [V; 3]| {
            let sum = l.s.m.bin(c, Bin::Mul, v[0], v[0]);
            let sum = l.fmad(v[1], v[1], sum);
            l.fmad(v[2], v[2], sum)
        };
        let (zero, full, tiny) = (number(self, 0.0), number(self, 1.0), number(self, 1e-12));
        let depth = held(self, own, ty, 3);
        let was = [self.float_at(cone[0])?, self.float_at(cone[1])?, self.float_at(cone[2])?];
        let long = square(self, was);
        let sees = self.s.m.cmp(c, pred::OGT, long, zero);
        let long = self.binary(35, long, tiny);
        let (over_long, mut length) = (self.unary(25, long), self.unary(24, long));
        let mut sum = was.map(|v| self.s.m.bin(c, Bin::Mul, v, over_long));
        let mut weight = full;
        let (least, steep) = (number(self, 1e-5), number(self, -1.0 / 0.15));
        for (column, row) in [(own, above), (own, below), (beside, above), (beside, below)] {
            let v = [0, 1, 2].map(|n| held(self, column, row, n));
            let its = held(self, column, row, 3);
            let long = square(self, v);
            let counts = self.s.m.cmp(c, pred::OGT, long, zero);
            let long = self.binary(35, long, tiny);
            let (over_long, len) = (self.unary(25, long), self.unary(24, long));
            // Its share: 1 at the same depth, nothing from 15 in a hundred of the depth on.
            let off = self.s.m.bin(c, Bin::Sub, its, depth);
            let off = self.unary(6, off);
            let its = self.binary(35, its, least);
            let off = self.s.m.bin(c, Bin::SDiv, off, its);
            let share = self.fmad(off, steep, full);
            let share = self.unary(7, share);
            let share = self.s.m.select(c, counts, share, zero);
            let much = self.s.m.bin(c, Bin::Mul, share, over_long);
            for (sum, v) in sum.iter_mut().zip(v) {
                *sum = self.fmad(v, much, *sum);
            }
            length = self.fmad(len, share, length);
            weight = self.s.m.bin(c, Bin::Add, weight, share);
        }
        let long = square(self, sum);
        let long = self.binary(35, long, tiny);
        let over_long = self.unary(25, long);
        let length = self.s.m.bin(c, Bin::SDiv, length, weight);
        let much = self.s.m.bin(c, Bin::Mul, over_long, length);
        for (at, sum) in cone.into_iter().zip(sum) {
            self.replace(at, |l, was| {
                let now = l.s.m.bin(l.cur, Bin::Mul, sum, much);
                l.s.m.select(l.cur, sees, now, was)
            })?;
        }
        Ok(())
    }
}
