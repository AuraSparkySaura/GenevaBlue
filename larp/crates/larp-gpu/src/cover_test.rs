use super::*;
use crate::uncover::tests::Card;

/// Numbers that are the same in every run.
struct Dice(u64);

impl Dice {
    fn of(&mut self, a: f32, b: f32) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        a + (b - a) * ((self.0 >> 40) as f32 / (1u64 << 24) as f32)
    }
}

const SIZE_OF: [f32; 2] = [480.0, 272.0];

/// A camera at `place` that looks `yaw` to the left of the second axis and `pitch` up, its picture shifted by `shift` pixels.
fn camera(place: [f32; 3], yaw: f32, pitch: f32, shift: [f32; 2]) -> Camera {
    let ((s, c), (t, u)) = (yaw.sin_cos(), pitch.sin_cos());
    Camera {
        right: [c, s, 0.0],
        up: [s * t, -c * t, u],
        back: [s * u, -c * u, -t],
        place,
        scale: [1.3049, 2.3198],
        shift: [0, 1].map(|i| 2.0 * shift[i] / SIZE_OF[i]),
        planes: [0.05, 10_000.0],
        size: SIZE_OF,
    }
}

/// What each pixel of the camera's picture shows: which box, and how far ahead (none: the number of boxes).
fn picture(c: &Camera, boxes: &[Cuboid]) -> Vec<(usize, f32)> {
    let [w, h] = c.size.map(|n| n as usize);
    let mut out = Vec::with_capacity(w * h);
    for y in 0..h {
        for x in 0..w {
            let at = c.place_at([x as f32 + 0.5, y as f32 + 0.5], 1.0);
            let one = [0, 1, 2].map(|i| 1.0 / (at[i] - c.place[i]));
            let mut best = (boxes.len(), f32::INFINITY);
            for (k, b) in boxes.iter().enumerate() {
                let (mut from, mut to) = (0.05f32, best.1);
                for i in 0..3 {
                    let (a, z) = ((b[0][i] - c.place[i]) * one[i], (b[1][i] - c.place[i]) * one[i]);
                    from = high(from, low(a, z));
                    to = low(to, high(a, z));
                }
                if from < to {
                    best = (k, from);
                }
            }
            out.push(best);
        }
    }
    out
}

/// The farthest depth of every cell, as the card has it.
fn cells(c: &Camera, seen: &[(usize, f32)]) -> Vec<f32> {
    let [scale, least] = c.nearness_of();
    let [w, h] = c.size.map(|n| n as usize);
    let n = CELL as usize;
    let mut out = Vec::new();
    for y in (0..h).step_by(n) {
        for x in (0..w).step_by(n) {
            let depth = |(px, py): (usize, usize)| {
                let (_, d) = seen[py.min(h - 1) * w + px.min(w - 1)];
                if d.is_finite() { (1.0 / d - least) / scale } else { 0.0 }
            };
            out.push((0..n * n).map(|k| depth((x + k % n, y + k / n))).fold(1.0, f32::min));
        }
    }
    out
}

fn map_of(old: Camera, now: Camera, boxes: &[Cuboid], moving: &[Cuboid]) -> Map {
    let size = old.size.map(|n| n as u32);
    let moving: Vec<Mover> = moving.iter().map(|b| Mover::new(b, 0.0, None)).collect();
    let past = Past::new(old, 1, size, cells(&old, &picture(&old, boxes)), &moving);
    Map::new(Arc::new(past), now, 3)
}

/// geneva (27 Dec 2026): a box turned round the upright axis by `yaw`: as it stands, the box around it along the axes of the
/// world, and as the title has it, in its own measure with the rows of its matrix.
fn askew(middle: [f32; 3], half: [f32; 3], yaw: f32) -> (Turned, Cuboid, (Cuboid, [[f32; 3]; 3])) {
    let (s, c) = yaw.sin_cos();
    let ways = [[c, s, 0.0], [-s, c, 0.0], [0.0, 0.0, 1.0]];
    let reach = [0, 1, 2].map(|j| (0..3).map(|i| (ways[i][j] * half[i]).abs()).sum::<f32>());
    let ends = |middle: [f32; 3], half: [f32; 3]| [-1.0f32, 1.0].map(|e| [0, 1, 2].map(|j| middle[j] + e * half[j]));
    (Turned { middle, ways, half }, ends(middle, reach), (ends([0.0; 3], half), ways))
}

/// The picture `seen` with turned boxes in it, numbered from `first` on.
fn with_turned(c: &Camera, mut seen: Vec<(usize, f32)>, first: usize, things: &[Turned]) -> Vec<(usize, f32)> {
    let w = c.size[0] as usize;
    for (p, best) in seen.iter_mut().enumerate() {
        let at = c.place_at([(p % w) as f32 + 0.5, (p / w) as f32 + 0.5], 1.0);
        let ray = [0, 1, 2].map(|i| at[i] - c.place[i]);
        for (k, t) in things.iter().enumerate() {
            let there = [0, 1, 2].map(|i| t.middle[i] - c.place[i]);
            let (mut from, mut to) = (0.05f32, best.1);
            for i in 0..3 {
                let (middle, along) = (dot(t.ways[i], there), dot(t.ways[i], ray));
                let (a, z) = ((middle - t.half[i]) / along, (middle + t.half[i]) / along);
                from = high(from, low(a, z));
                to = low(to, high(a, z));
            }
            if from < to {
                *best = (first + k, from);
            }
        }
    }
    seen
}

/// What may have moved is cut out of the older picture, and the place around it is not: of cars, people and signs that stand
/// askew no cell is left closed whose farthest pixel shows them, far fewer are opened than around their boxes along the axes
/// of the world, and more of what stands behind other things is found for it. With all of them gone, nothing that was called
/// hidden is seen. Turned the wrong way they leave cells closed: that this is seen here is tried as well.
#[test]
fn what_moves_is_cut_out_and_the_place_around_it_is_not() {
    const CAR: ([f32; 3], f32) = ([1.1, 2.5, 0.75], 0.0);
    const SIGN: ([f32; 3], f32) = ([12.0, 0.6, 2.5], 4.5);
    const PERSON: ([f32; 3], f32) = ([0.3, 0.3, 0.9], 0.0);
    // Cells that show one of them; those left closed, and left closed with all of them turned the wrong way; cells opened,
    // and opened by the rule before; things called hidden, and by the rule before.
    let of = |kind: usize| -> [usize; 7] {
        let mut sums = [0usize; 7];
        for seed in 0..6u64 {
            let mut d = Dice(0x9E37_79B9 * (seed + 1) + kind as u64 * 7919);
            let at = [d.of(-50.0, 50.0), d.of(-50.0, 50.0), 1.7];
            let boxes = town(&mut d, at);
            let (yaw, pitch) = (d.of(0.0, 6.3), d.of(-0.1, 0.1));
            let (way, turn) = [(0.0, 0.0), (0.0, 0.25), (0.3, 0.1), (2.0, 0.06)][kind];
            let round = d.of(0.0, 6.3);
            let to = [at[0] + way * round.cos(), at[1] + way * round.sin(), at[2]];
            let old = camera(at, yaw, pitch, [0.25, -0.4]);
            let now = camera(to, yaw + d.of(-turn, turn), pitch, [-0.1, 0.3]);
            let mut things = Vec::new();
            while things.len() < 14 {
                let (far, round) = (d.of(3.5, 70.0), d.of(0.0, std::f32::consts::TAU));
                let (half, up) = [CAR, SIGN, CAR, PERSON][things.len() % 4];
                let thing = askew([at[0] + far * round.cos(), at[1] + far * round.sin(), half[2] + up], half, d.of(0.0, 6.3));
                if (0..2).any(|i| at[i] < thing.1[0][i] - 1.0 || at[i] > thing.1[1][i] + 1.0) {
                    things.push(thing);
                }
            }
            let first = boxes.len() + 1;
            let turned: Vec<Turned> = things.iter().map(|t| t.0).collect();
            let seen = with_turned(&old, picture(&old, &boxes), first, &turned);
            let raw = cells(&old, &seen);
            let movers = |wrong: bool| -> Vec<Mover> {
                // (The other way round: rows for columns.)
                let other = |rows: [[f32; 3]; 3]| [0, 1, 2].map(|i| [0, 1, 2].map(|j| rows[j][i]));
                let mover = |&(_, around, (own, rows)): &(Turned, Cuboid, (Cuboid, [[f32; 3]; 3]))| {
                    Mover::new(&around, 0.0, Some((own, if wrong { other(rows) } else { rows })))
                };
                things.iter().map(mover).collect()
            };
            assert!(movers(false).iter().chain(&movers(true)).all(|m| m.known), "turned either way it reaches as far");
            let past = |moving: &[Mover]| Past::new(old, 1, SIZE_OF.map(|n| n as u32), raw.clone(), moving);
            let (plain, fine, wrong, mut before) = (past(&[]), past(&movers(false)), past(&movers(true)), past(&[]));
            for m in movers(false) {
                before.open_around(&m.around);
            }
            let (w, n) = (SIZE_OF[0] as usize, CELL as usize);
            for k in 0..raw.len() {
                let (x, y) = (k % plain.wide * n, k / plain.wide * n);
                let (farthest, _) = (0..n * n)
                    .map(|p| seen[(y + p / n) * w + x + p % n])
                    .fold((0, 0.0), |a, b| if b.1 > a.1 { b } else { a });
                if farthest >= first {
                    sums[0] += 1;
                    sums[1] += usize::from(fine.cells[k] > 0.0);
                    sums[2] += usize::from(wrong.cells[k] > 0.0);
                }
                sums[3] += usize::from(plain.cells[k] > 0.0 && fine.cells[k] == 0.0);
                sums[4] += usize::from(plain.cells[k] > 0.0 && before.cells[k] == 0.0);
            }
            let gone = widths(&picture(&now, &boxes), boxes.len());
            for (past, sum) in [(fine, 5), (before, 6)] {
                let map = Map::new(Arc::new(past), now, 3);
                for (k, b) in boxes.iter().enumerate() {
                    if map.hides(b) == Answer::Hidden {
                        sums[sum] += 1;
                        assert!(gone[k] <= GAP as usize + 2, "seed {seed}, kind {kind}: box {k} {b:?} is hidden, and {} pixels wide", gone[k]);
                    }
                }
            }
        }
        sums
    };
    let all: Vec<[usize; 7]> = std::thread::scope(|s| {
        let runs: Vec<_> = (0..4).map(|kind| s.spawn(move || of(kind))).collect();
        runs.into_iter().map(|r| r.join().unwrap()).collect()
    });
    larp_core::outln!(
        "still, turning, on foot, driving: [cells that show what moves, left closed, left closed if turned wrong, opened, opened before, hidden, hidden \
         before] {all:?}"
    );
    let [shown, left, wrong, opened, opened_before, hidden, hidden_before] =
        all.iter().fold([0usize; 7], |a, b| [0, 1, 2, 3, 4, 5, 6].map(|i| a[i] + b[i]));
    assert!(shown > 1_000 && left == 0, "{left} of {shown} cells that show what moves still hide things");
    assert!(wrong * 4 > shown, "turned the wrong way {wrong} of {shown} cells are left closed: too few for a mistake to be seen");
    assert!(opened * 2 < shown * 3 && opened * 3 < opened_before, "{opened} cells opened for {shown}, {opened_before} by the rule before");
    assert!(hidden * 10 >= hidden_before * 13, "{hidden} things found hidden, {hidden_before} by the rule before");
}

/// A box is turned by the title's numbers only where they make the box that it gives of the thing in the world.
#[test]
fn a_box_is_turned_only_where_the_title_s_numbers_agree() {
    let (turned, around, (own, rows)) = askew([900.0, -400.0, 8.0], [12.0, 0.6, 2.5], 0.8);
    let near = |a: &Turned, b: &Turned| {
        let all = |t: &Turned| [t.middle, t.half, t.ways[0], t.ways[1], t.ways[2]].concat();
        all(a).iter().zip(all(b)).all(|(a, b)| (a - b).abs() < 1e-2)
    };
    assert!(Turned::of(&around, &own, rows).is_some_and(|t| near(&t, &turned)));
    // The same thing, made twice as large as its own measure by its matrix.
    let small = own.map(|corner| corner.map(|v| v * 0.5));
    assert!(Turned::of(&around, &small, rows.map(|r| r.map(|v| v * 2.0))).is_some_and(|t| near(&t, &turned)));
    let other = [own[0], [12.0, 0.6, 4.0]];
    assert_eq!(Turned::of(&around, &other, rows), None, "another thing's box");
    assert_eq!(Turned::of(&around, &own, [rows[0], rows[0], rows[2]]), None, "a matrix half written");
    assert_eq!(Turned::of(&around, &own, [[0.0; 3]; 3]), None);
    assert_eq!(Turned::of(&around, &own, [[f32::NAN; 3]; 3]), None);
    // Told nothing, or nothing that agrees: the box along the axes of the world. Doors and limbs reach out of either.
    let straight = Mover::new(&around, 0.5, None);
    assert!(!straight.known && straight.turned.ways == Turned::straight(&around).ways);
    assert_eq!(Mover::new(&around, 0.5, Some((other, rows))), straight);
    let askew = Mover::new(&around, 0.5, Some((own, rows)));
    assert!(askew.known && askew.around == straight.around);
    assert!((0..3).all(|i| (askew.turned.half[i] - turned.half[i] - 0.5).abs() < 1e-2));
}

/// For every box how thick what is seen of it is: the most that a pixel of it has both across and down.
fn widths(seen: &[(usize, f32)], boxes: usize) -> Vec<usize> {
    let [w, h] = SIZE_OF.map(|n| n as usize);
    let mut runs = vec![[0usize; 2]; w * h];
    let mut run = |axis: usize, places: &[usize]| {
        let mut from = 0;
        while from < places.len() {
            let same = places[from..].iter().take_while(|&&p| seen[p].0 == seen[places[from]].0).count();
            places[from..from + same].iter().for_each(|&p| runs[p][axis] = same);
            from += same;
        }
    };
    (0..h).for_each(|y| run(0, &(0..w).map(|x| y * w + x).collect::<Vec<_>>()));
    (0..w).for_each(|x| run(1, &(0..h).map(|y| y * w + x).collect::<Vec<_>>()));
    let mut out = vec![0; boxes + 1];
    for (&(k, _), r) in seen.iter().zip(&runs) {
        out[k] = out[k].max(r[0].min(r[1]));
    }
    out
}

/// A made-up place: the ground, houses, walls, posts and small things around `at`, none of them at the camera.
fn town(dice: &mut Dice, at: [f32; 3]) -> Vec<Cuboid> {
    let mut boxes = vec![[[-600.0, -600.0, -1.0], [600.0, 600.0, 0.0]]];
    while boxes.len() < 90 {
        let (far, round) = (dice.of(5.0, 180.0), dice.of(0.0, std::f32::consts::TAU));
        let half = match boxes.len() % 5 {
            0 | 1 => [dice.of(3.0, 12.0), dice.of(3.0, 12.0), dice.of(3.0, 9.0)],
            2 => {
                let long = dice.of(5.0, 40.0);
                if dice.of(0.0, 1.0) < 0.5 { [long, 0.2, 1.6] } else { [0.2, long, 1.6] }
            }
            3 => [0.15, 0.15, 4.0],
            _ => [dice.of(0.3, 2.2), dice.of(0.3, 2.2), dice.of(0.3, 0.9)],
        };
        let middle = [at[0] + far * round.cos(), at[1] + far * round.sin(), half[2]];
        let b = [0, 1].map(|end| [0, 1, 2].map(|i| middle[i] + half[i] * [-1.0, 1.0][end]));
        if (0..2).any(|i| at[i] < b[0][i] - 4.0 || at[i] > b[1][i] + 4.0) {
            boxes.push(b);
        }
    }
    boxes
}

/// Whatever is called hidden is not seen, but for a gap as wide as is allowed: in made-up places, from a camera that stands
/// still, turns, walks and drives. And enough of what is not seen is called hidden for it to be of use.
#[test]
fn what_is_called_hidden_is_not_seen() {
    // (`LARP_TEST_SEEDS`: more places than the 24.)
    let places = std::env::var("LARP_TEST_SEEDS").ok().and_then(|n| n.parse().ok()).unwrap_or(24u64);
    const PARTS: usize = 3;
    let of = |kind: usize, part: usize| -> [usize; 4] {
        let mut sums = [0usize; 4];
        for seed in (part as u64..places).step_by(PARTS) {
            let mut d = Dice(0x9E37_79B9 * (seed + 1) + kind as u64 * 7919);
            let at = [d.of(-50.0, 50.0), d.of(-50.0, 50.0), if seed % 4 == 3 { d.of(6.0, 25.0) } else { 1.7 }];
            let boxes = town(&mut d, at);
            let (yaw, pitch) = (d.of(0.0, 6.3), if seed % 4 == 3 { d.of(-0.4, 0.0) } else { d.of(-0.1, 0.1) });
            // (Still, turning, on foot, driving: between two pictures two frames apart.)
            let (way, turn) = [(0.0, 0.0), (0.0, 0.25), (0.3, 0.1), (2.0, 0.06)][kind];
            let round = d.of(0.0, 6.3);
            let to = [at[0] + way * round.cos(), at[1] + way * round.sin(), at[2] + d.of(-0.15, 0.15) * way];
            let shift = |d: &mut Dice| [d.of(-0.5, 0.5), d.of(-0.5, 0.5)];
            let old = camera(at, yaw, pitch, shift(&mut d));
            let now = camera(to, yaw + d.of(-turn, turn), pitch + d.of(-turn, turn) * 0.3, shift(&mut d));
            let map = map_of(old, now, &boxes, &[]);
            let seen = widths(&picture(&now, &boxes), boxes.len());
            for (k, b) in boxes.iter().enumerate() {
                let hidden = map.hides(b) == Answer::Hidden;
                let there = now.frame(b).is_some_and(|f| (0..2).all(|i| f.most[i] > 0.0 && f.least[i] < SIZE_OF[i]));
                sums[0] += usize::from(there && seen[k] == 0);
                sums[1] += usize::from(there && hidden);
                assert!(!hidden || seen[k] <= GAP as usize + 2, "seed {seed}, kind {kind}: box {k} {b:?} is hidden, and {} pixels wide", seen[k]);
                sums[2] += usize::from(hidden && seen[k] > 0);
                sums[3] += usize::from(there && map.hides_whole(b) == Answer::Hidden);
            }
        }
        sums
    };
    let all: Vec<[usize; 4]> = std::thread::scope(|s| {
        let of = &of;
        let runs: Vec<_> = (0..4 * PARTS).map(|i| s.spawn(move || of(i / PARTS, i % PARTS))).collect();
        let parts: Vec<[usize; 4]> = runs.into_iter().map(|r| r.join().unwrap()).collect();
        parts.chunks(PARTS).map(|p| [0, 1, 2, 3].map(|i| p.iter().map(|s| s[i]).sum())).collect()
    });
    larp_core::outln!(
        "still, turning, on foot, driving: [not seen, of those called hidden, called hidden with a pixel seen, called hidden when the whole \
         of a thing was asked at once] {all:?}"
    );
    for (k, share) in [0.7, 0.6, 0.6, 0.35].into_iter().enumerate() {
        assert!(all[k][1] as f64 >= share * all[k][0] as f64, "{k}: {:?}", all[k]);
        assert!(all[k][1] >= all[k][3], "{k}: {:?}", all[k]);
    }
}

const WALL: Cuboid = [[-30.0, 20.0, 0.0], [30.0, 20.4, 6.0]];

/// A house 60 metres off whose middle is `x` to the right, `high` high.
/// How long the question takes for the things of a real street, before real depths: `LARP_TEST_COVER` names a folder with
/// `camera.bin` (the title's record), `things.bin` (22 numbers each: type, box, own box, rows) and `depth-<n>.bin`.
#[test]
#[ignore = "needs a folder of recorded things and depths"]
fn a_real_street_is_asked_quickly() {
    let Some(folder) = std::env::var_os("LARP_TEST_COVER").map(std::path::PathBuf::from) else { return };
    let read = |name: &str| std::fs::read(folder.join(name)).unwrap();
    let floats = |name: &str| read(name).chunks_exact(4).map(|b| f32::from_le_bytes(b.try_into().unwrap())).collect::<Vec<f32>>();
    let now = Camera::of(&read("camera.bin")[..Camera::RECORD].try_into().unwrap()).unwrap();
    let things = floats("things.bin");
    let things: Vec<(u32, Cuboid, Mover)> = things
        .chunks_exact(22)
        .map(|t| {
            let three = |at: usize| [t[at], t[at + 1], t[at + 2]];
            let around = [three(1), three(4)];
            let margin = [0.0, 0.0, 0.5, 0.5, 0.1][t[0] as usize % 12 % 5];
            let b = [around[0].map(|v| v - margin), around[1].map(|v| v + margin)];
            (t[0] as u32, b, Mover::new(&around, margin, Some(([three(7), three(10)], [three(13), three(16), three(19)]))))
        })
        .collect();
    let movers: Vec<Mover> = things.iter().filter(|t| (2..=4).contains(&t.0)).map(|t| t.2).collect();
    larp_core::outln!("{} things, {} may move, {} of them turned as they stand", things.len(), movers.len(), movers.iter().filter(|m| m.known).count());
    for step in [0.0, 0.7] {
        for r in 1..=8 {
            // (Two frames ago the camera stood so far back.)
            let old = Camera { place: [0, 1, 2].map(|i| now.place[i] + now.back[i] * step), ..now };
            let depths = floats(&format!("depth-{r}.bin"));
            let begun = std::time::Instant::now();
            let past = Past::new(old, 1, old.size.map(|n| n as u32), depths, &movers);
            let made = begun.elapsed();
            let open = past.cells.iter().filter(|w| **w == 0.0).count() * 100 / past.cells.len();
            let map = Map::new(Arc::new(past), now, 3);
            let begun = std::time::Instant::now();
            let mut all = [[0u32; ANSWERS]; 16];
            let mut slowest = std::time::Duration::ZERO;
            let before = things.iter().filter(|(_, b, _)| map.hides_whole(b) == Answer::Hidden).count();
            for (k, b, _) in &things {
                let one = std::time::Instant::now();
                all[*k as usize][map.hides(b) as usize] += 1;
                slowest = slowest.max(one.elapsed());
            }
            let took = begun.elapsed();
            let hidden = [1, 2, 3, 4, 12, 13].map(|k: usize| format!("{}/{}", all[k][0], all[k].iter().sum::<u32>()));
            let answers = [0, 1, 2, 3, 4, 5].map(|a| all.iter().map(|k| k[a]).sum::<u32>());
            larp_core::outln!(
                "{step} m, depth {r}: picture {made:?}, {open}% open; all asked in {took:?}, the slowest {slowest:?}; hidden of types 1 2 3 4 12 13: {}; hidden, unknown, open, moved, gap, border {answers:?}; {before} hidden when asked whole",
                hidden.join(" ")
            );
        }
    }
}

fn house(x: f32, high: f32) -> Cuboid {
    [[x - 5.0, 60.0, 0.0], [x + 5.0, 70.0, high]]
}

#[test]
fn a_house_behind_a_wall_is_hidden_and_one_that_looks_over_it_is_not() {
    let at = camera([0.0, 0.0, 1.7], 0.0, 0.0, [0.2, -0.3]);
    let all = |b: Cuboid| vec![[[-600.0, -600.0, -1.0], [600.0, 600.0, 0.0]], WALL, b];
    let ask = |b: Cuboid, now: Camera, moving: &[Cuboid]| map_of(at, now, &all(b), moving).hides(&b);
    assert_eq!(ask(house(0.0, 8.0), at, &[]), Answer::Hidden);
    assert_eq!(ask(house(0.0, 18.0), at, &[]), Answer::Open, "its roof looks over the wall");
    assert_eq!(ask(house(0.0, 8.0), at, &[WALL]), Answer::Open, "the wall may have moved off");
    assert_eq!(ask([[-5.0, 12.0, 0.0], [5.0, 18.0, 2.0]], at, &[]), Answer::Open, "before the wall");
    assert_eq!(ask([[-5.0, 18.0, 0.0], [5.0, 24.0, 2.0]], at, &[]), Answer::Open, "in the wall");
    assert_eq!(ask([[-5.0, -24.0, 0.0], [5.0, -18.0, 2.0]], at, &[]), Answer::Unknown, "behind the camera");
    assert_eq!(ask([[-1.0, -1.0, 0.0], [1.0, 1.0, 2.0]], at, &[]), Answer::Unknown, "around it");
    // Two steps up, and it looks over the wall: nothing between is certain, so it is shown before.
    let up = |z: f32| Camera { place: [0.0, 0.0, 1.7 + z], ..at };
    assert_eq!(ask(house(0.0, 8.0), up(0.2), &[]), Answer::Hidden);
    assert_eq!(ask(house(0.0, 14.0), up(1.5), &[]), Answer::Open);
    // Across the left border of the picture: hidden while that stays shut, not when the camera turns to it.
    let side = house(-48.0, 8.0);
    let f = at.frame(&side).unwrap();
    assert!(f.least[0] < 0.0 && f.most[0] > 0.0, "{f:?}");
    let long: Cuboid = [[-60.0, 20.0, 0.0], [30.0, 20.4, 6.0]];
    let asked = |now: Camera| map_of(at, now, &[long, side], &[]).hides(&side);
    assert_eq!(asked(at), Answer::Hidden);
    assert_eq!(asked(camera(at.place, -0.05, 0.0, [0.0; 2])), Answer::Hidden, "turned to the right");
    assert_eq!(asked(camera(at.place, 0.05, 0.0, [0.0; 2])), Answer::Border, "turned to the left");
}

/// Two walls that cover a house together, one nearer: from two metres to the side a gap is open between them.
#[test]
fn a_gap_that_opens_between_two_walls_shows_the_house() {
    let at = camera([0.0, 0.0, 1.7], 0.0, 0.0, [0.0; 2]);
    let near: Cuboid = [[-30.0, 15.0, -3.0], [0.3, 15.4, 6.0]];
    let far: Cuboid = [[0.0, 40.0, -3.0], [60.0, 40.4, 12.0]];
    let house: Cuboid = [[-20.0, 60.0, 0.0], [10.0, 70.0, 8.0]];
    let boxes = [near, far, house];
    let ask = |x: f32| {
        let now = Camera { place: [x, 0.0, 1.7], ..at };
        (map_of(at, now, &boxes, &[]).hides(&house), widths(&picture(&now, &boxes), 3)[2])
    };
    assert_eq!(ask(0.0), (Answer::Hidden, 0));
    let (answer, wide) = ask(2.0);
    assert!(wide > 8 && answer != Answer::Hidden, "{answer:?}, {wide} pixels wide");
    let (answer, wide) = ask(-2.0);
    assert_eq!((answer, wide), (Answer::Hidden, 0), "the other way they close up");
}

/// The camera of a copy is found by its shift, one that shifts nothing never; a past grows old; the same picture sent again
/// is no news.
#[test]
fn a_copy_finds_its_camera() {
    let shifts: Vec<[f32; 2]> = (1..20).map(|k| [k as f32 * 0.754_88 % 1.0 - 0.5, k as f32 * 0.569_84 % 1.0 - 0.5]).collect();
    let cam = |k: usize| camera([k as f32, 0.0, 1.7], 0.0, 0.0, shifts[k]);
    let size = SIZE_OF.map(|n| n as u32);
    let sent = |number: u32, k: usize| Some(Sent { number, shift: [-shifts[k][0], shifts[k][1]], size });
    let full = |picture: u32| move |s: &Sent| Some((vec![0.5f32; s.cells()], picture));
    let of = |s: &Scans| s.scans.back().unwrap().map.as_ref().map(|m| m.age());
    let mut s = Scans::new();
    s.begin(cam(0), 0, &[], |_| None);
    assert_eq!(of(&s), None);
    s.begin(cam(1), 1, &[sent(1, 0)], |_| None);
    assert_eq!(of(&s), None, "sent, not there yet");
    s.begin(cam(2), 2, &[sent(1, 0), sent(2, 1)], |s| (s.number == 1).then(|| (vec![0.5; s.cells()], 7)));
    assert_eq!(of(&s), Some((2, 2.0)), "the newest that is there");
    s.begin(cam(3), 3, &[sent(2, 1), sent(3, 2)], full(8));
    assert_eq!(of(&s), Some((1, 1.0)));
    s.begin(cam(4), 4, &[sent(4, 3)], full(8));
    assert_eq!(of(&s), Some((2, 2.0)), "the same picture again");
    s.begin(cam(5), 5, &[sent(5, 15)], full(9));
    assert_eq!(of(&s), Some((3, 3.0)), "a camera there was not");
    // The same camera in the same frame is the same scan; frames later it is another.
    assert!(s.under_way(&cam(5), 5).is_some() && s.under_way(&cam(5), 6).is_some());
    assert!(s.under_way(&cam(5), 7).is_none() && s.under_way(&cam(9), 5).is_none());
    for k in 6..9 {
        s.begin(cam(k), k as u64, &[], |_| None);
    }
    assert_eq!(of(&s), Some((6, 6.0)));
    s.begin(cam(9), 9, &[], |_| None);
    assert_eq!(of(&s), None, "too old");
    // Two cameras of one shift.
    let mut s = Scans::new();
    s.begin(cam(0), 0, &[], |_| None);
    s.begin(Camera { place: [9.0; 3], ..cam(0) }, 1, &[], |_| None);
    s.begin(cam(1), 2, &[sent(1, 0)], full(1));
    assert_eq!(of(&s), None);
}

#[test]
fn a_thing_goes_after_four_scans_and_is_back_at_once() {
    use Verdict::*;
    let a = 0x1_2345_6780usize;
    let run = |hidden: &[bool], from: u64| hidden.iter().enumerate().map(|(k, &h)| verdict(a, h, from + k as u64)).collect::<Vec<_>>();
    assert_eq!(run(&[true, true, true, true, true, true], 100), [Shown, Shown, Shown, Shown, LeftOut, LeftOut]);
    assert_eq!(run(&[false, true, true, true, true, false, true], 106), [Back, Shown, Shown, Shown, LeftOut, Back, Shown]);
    // The scan's number in its last bits begins again.
    assert_eq!(run(&[false, true, true, true, true], 0x7FFD), [Shown, Shown, Shown, Shown, LeftOut]);
    // Another thing in the same place of the table: it is not known.
    let other = (1..1usize << 24)
        .map(|k| a + k * 16)
        .find(|o| ((*o as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ (a as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)) >> 48 == 0)
        .unwrap();
    assert_eq!(verdict(other, true, 0x8002), Shown);
    assert_eq!(verdict(a, true, 0x8003), Shown);
}

/// The camera out of the title's record, with numbers read from a frame of 27 December 2026 at 960 by 544.
#[test]
fn the_title_s_camera_is_read() {
    let c = Camera { size: [960.0, 544.0], ..camera([-300.5, 800.25, 118.0], 1.0, -0.1, [0.25, -0.4]) };
    let mut record = [0u8; Camera::RECORD];
    let mut put = |at: usize, v: &[f32]| v.iter().enumerate().for_each(|(i, v)| record[at + 4 * i..][..4].copy_from_slice(&v.to_le_bytes()));
    put(0x80, &c.scale[..1]);
    put(0x94, &c.scale[1..]);
    put(0xA0, &c.shift);
    put(0xC0, &c.right);
    put(0xD0, &c.up);
    put(0xE0, &c.back);
    put(0xF0, &c.place);
    put(0x6D0, &c.planes);
    put(0x720, &c.size);
    assert_eq!(Camera::of(&record), Some(c));
    record[0xC0..0xCC].fill(0);
    assert_eq!(Camera::of(&record), None);
    assert_eq!(Camera::of(&[0; Camera::RECORD]), None);
    // A place, its pixel, and back; the depth of what is nearest is 1, of the farthest 0.
    let at = [-320.0, 815.0, 119.0];
    let v = c.view(at);
    let back = c.place_at(c.pixel(v), v[2]);
    assert!((0..3).all(|i| (back[i] - at[i]).abs() < 1e-2), "{at:?} {back:?}");
    assert!((c.nearness(1.0) - 20.0).abs() < 1e-3 && c.nearness(0.0) == 0.0);
    assert!((1.0 / c.nearness(0.000_995) - 50.0).abs() < 0.1, "{}", 1.0 / c.nearness(0.000_995));
}

/// The card's program and the way back: the farthest depth of every 8 by 8 pixels of a picture that is not a whole number of
/// them wide, the number of the picture, and the copy's own number behind it. Run by hand (`--ignored`).
#[test]
#[ignore = "needs the card"]
fn the_card_makes_the_depth_small() {
    let mut card = Card::new();
    let pass = Pass::new(&card.device).unwrap();
    let [w, h] = [205usize, 100];
    let mut dice = Dice(77);
    let texels: Vec<f32> = (0..w * h).map(|_| dice.of(0.0, 1.0).powi(4)).collect();
    let t = card.texture([w as u32, h as u32], DXGI_FORMAT_R32_FLOAT, D3D12_RESOURCE_FLAG_NONE);
    card.fill(&t, DXGI_FORMAT_R32_FLOAT, &texels);
    let (wide, high) = (w.div_ceil(8), h.div_ceil(8));
    for number in 1..=COPIES + 1 {
        pass.commands(&card.device, &card.list, &t, DXGI_FORMAT_R32_FLOAT, [w as u32, h as u32], 40 + number);
        let turn = crate::host::transition(&pass.cells, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_SOURCE);
        // SAFETY: an open list and a live buffer.
        unsafe { card.list.ResourceBarrier(&[turn]) };
        assert_eq!(pass.copy(&card.list, wide * high), Some(number));
        assert!(pass.arrived(number, wide * high).is_none(), "it has not run");
        card.run();
        let (cells, picture) = pass.arrived(number, wide * high).unwrap();
        assert_eq!(picture, 40 + number);
        for (k, &z) in cells.iter().enumerate() {
            let (x, y) = (k % wide * 8, k / wide * 8);
            let least = (y..(y + 8).min(h)).flat_map(|y| (x..(x + 8).min(w)).map(move |x| (x, y))).map(|(x, y)| texels[y * w + x]).fold(1.0, f32::min);
            assert_eq!(z, least, "cell {k}");
        }
    }
    assert!(pass.arrived(2, wide * high).is_some());
    assert!(pass.arrived(1, wide * high).is_none(), "the last one has its place");
}
