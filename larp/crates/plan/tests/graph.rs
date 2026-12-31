use plan::{
    Access, InvalidAccess, Job,
    Mode::*,
    Queue::{self, *},
    RangeError, schedule,
};

fn read(resource: u64, offset: u64, len: u64) -> Access {
    Access {
        resource,
        offset,
        len,
        mode: Read,
    }
}

fn write(resource: u64, offset: u64, len: u64) -> Access {
    Access {
        mode: Write,
        ..read(resource, offset, len)
    }
}

fn job(queue: Queue, accesses: &[Access]) -> Job {
    Job {
        queue,
        draw_pass: None,
        accesses: accesses.to_vec(),
    }
}

fn draw(queue: Queue, id: u64) -> Job {
    Job {
        draw_pass: Some(id),
        ..job(queue, &[])
    }
}

fn waits(jobs: &[Job]) -> Vec<Vec<usize>> {
    schedule(jobs)
        .unwrap()
        .iter()
        .map(|row| row.waits().to_vec())
        .collect()
}

#[test]
fn empty_and_invalid() {
    assert!(waits(&[]).is_empty());
    assert!(waits(&[job(Graphics, &[])])[0].is_empty());
    for (access, reason) in [
        (read(4, 0, 0), RangeError::Empty),
        (write(4, u64::MAX, 1), RangeError::Overflow),
        (read(1, 7, u64::MAX), RangeError::Overflow),
    ] {
        let jobs = [
            draw(Copy, 0),
            job(Compute, &[read(0, 0, 1), access, write(0, 0, 0)]),
        ];
        let err = schedule(&jobs).unwrap_err();
        assert_eq!(
            err,
            InvalidAccess {
                job: 1,
                access: 1,
                reason
            }
        );
        assert!(err.to_string().contains("job 1"));
        assert!(err.to_string().contains("access 1"));
    }
    assert!(schedule(&[job(Copy, &[write(u64::MAX, 0, u64::MAX)])]).is_ok());
}

#[test]
fn one_byte_overlap_and_two_unordered_readers() {
    let jobs = [
        job(Graphics, &[read(9, 0, 16)]),
        job(Compute, &[read(9, 8, 8)]),
        job(Copy, &[write(9, 16, 3), write(8, 0, 20)]),
        job(Copy, &[write(9, 15, 1)]),
        job(Graphics, &[read(9, 14, 1)]),
        job(Graphics, &[read(9, 15, 1), read(9, 15, 1)]),
        job(Compute, &[write(9, 16, 1)]),
    ];
    assert_eq!(
        waits(&jobs),
        [vec![], vec![], vec![], vec![1, 0], vec![], vec![3], vec![2]]
    );
}

#[test]
fn containment_splits_and_queue_inheritance() {
    let jobs = [
        job(Copy, &[write(2, 0, 100)]),
        job(Compute, &[write(2, 20, 60), read(2, 40, 3)]),
        job(Graphics, &[read(2, 0, 100)]),
        job(Graphics, &[write(2, 99, 1)]),
        job(Copy, &[write(2, 0, 100), write(2, 1, 1)]),
        job(Compute, &[read(2, 0, 1)]),
        job(Compute, &[read(2, 99, 1)]),
    ];
    assert_eq!(
        waits(&jobs),
        [vec![], vec![0], vec![1], vec![], vec![3], vec![4], vec![]]
    );
}

#[test]
fn nonadjacent_draws_and_mixed_dependencies() {
    let mut jobs = [
        draw(Graphics, 7),
        draw(Compute, 8),
        draw(Copy, 7),
        draw(Compute, 7),
        draw(Graphics, 8),
        draw(Graphics, 7),
    ];
    jobs[1].accesses.push(write(1, 2, 5));
    jobs[2].accesses.push(read(1, 3, 1));
    assert_eq!(
        waits(&jobs),
        [vec![], vec![], vec![1, 0], vec![2], vec![1], vec![3]]
    );
}

// Reference graph. Direct predecessors are computed by inspecting every older
// job. Close it transitively, then keep only maximal predecessors outside FIFO.
fn all_pairs(jobs: &[Job]) -> Vec<Vec<usize>> {
    assert!(jobs.len() < 64);
    let mut ancestors = vec![0_u64; jobs.len()];
    let mut result = Vec::new();
    for (i, a) in jobs.iter().enumerate() {
        for (j, b) in jobs[..i].iter().enumerate() {
            let edge = a.queue == b.queue
                || (a.draw_pass.is_some() && a.draw_pass == b.draw_pass)
                || a.accesses.iter().any(|x| {
                    b.accesses.iter().any(|y| {
                        x.resource == y.resource
                            && (x.mode == Write || y.mode == Write)
                            && x.offset < y.offset + y.len
                            && y.offset < x.offset + x.len
                    })
                });
            if edge {
                ancestors[i] |= (1 << j) | ancestors[j];
            }
        }
        let mut direct = ancestors[i];
        for j in 0..i {
            if ancestors[i] & (1 << j) != 0 {
                direct &= !ancestors[j];
            }
        }
        result.push(
            (0..i)
                .rev()
                .filter(|&j| direct & (1 << j) != 0 && jobs[j].queue != a.queue)
                .collect(),
        );
    }
    result
}

struct Random(u64);
impl Random {
    fn pick(&mut self, bound: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % bound
    }
}

fn batch(rng: &mut Random, count: usize, resources: u64, span: u64, max_access: u64) -> Vec<Job> {
    (0..count)
        .map(|_| {
            let queue = [Graphics, Compute, Copy][rng.pick(3) as usize];
            let draw_pass = (rng.pick(4) == 0).then(|| rng.pick(8));
            let accesses = (0..rng.pick(max_access + 1))
                .map(|_| {
                    let a = read(rng.pick(resources), rng.pick(span), 1 + rng.pick(32));
                    if rng.pick(3) == 0 {
                        Access { mode: Write, ..a }
                    } else {
                        a
                    }
                })
                .collect();
            Job {
                queue,
                draw_pass,
                accesses,
            }
        })
        .collect()
}

#[test]
fn random_100000_against_all_pairs() {
    let mut rng = Random(0xe4b1_d968_c27f_b8a7);
    for case in 0..100_000 {
        let n = rng.pick(19) as usize;
        let resources = 1 + rng.pick(6);
        let span = [1, 8, 32, 256, 4096][case % 5];
        let jobs = batch(&mut rng, n, resources, span, 4);
        assert_eq!(waits(&jobs), all_pairs(&jobs), "case {case} {jobs:?}");
    }
}

#[test]
#[ignore = "run separately in release mode for timing"]
fn timing_5000_jobs() {
    use std::{
        hint::black_box,
        time::{Duration, Instant},
    };
    let mut rng = Random(0x115a_b009_2de3_0289);
    for (name, resources, span) in [("mixed", 64, 65536), ("dense", 1, 64)] {
        let mut jobs = batch(&mut rng, 5000, resources, span, 4);
        for (i, j) in jobs.iter_mut().enumerate() {
            if j.accesses.is_empty() {
                j.accesses.push(read(0, i as u64 % span, 8));
            }
        }
        let count: usize = jobs.iter().map(|j| j.accesses.len()).sum();
        let expected = schedule(&jobs).unwrap();
        let mut times = Vec::new();
        for _ in 0..41 {
            let start = Instant::now();
            let output = schedule(black_box(&jobs)).unwrap();
            times.push(start.elapsed());
            assert_eq!(output, expected);
        }
        times.sort_unstable();
        println!(
            "{name} {count} accesses min {:?} median {:?} p95 {:?} max {:?}",
            times[0], times[20], times[38], times[40]
        );
        assert!(
            times[20] < Duration::from_millis(5),
            "{name} median exceeded 5 ms"
        );
    }
}

#[test]
fn isolated_ranges_touching_nested_ranges() {
    // Only the outer writer overlaps the singleton-sized middle read.
    // Its adjacent neighbors end and start at exactly its boundaries.
    let jobs = [
        job(Copy, &[write(0, 0, 4), write(1, 4, 8)]),
        job(Graphics, &[write(0, 4, 8)]),
        job(Compute, &[write(0, 12, 4)]),
        job(Copy, &[read(0, 7, 1)]),
        job(Compute, &[read(0, 7, 1)]),
        job(Graphics, &[write(0, 7, 1)]),
    ];
    assert_eq!(
        waits(&jobs),
        [vec![], vec![], vec![], vec![1], vec![1], vec![4, 3]]
    );
    assert_eq!(waits(&jobs), all_pairs(&jobs));
}

// A full local barrier separates the current job from every earlier job on
// that queue. Check only the still-overlapping suffix, newest conflict first.
fn reference_barriers(jobs: &[Job]) -> Vec<Option<usize>> {
    let mut first = [0; 3];
    let mut result = Vec::new();
    for (i, job) in jobs.iter().enumerate() {
        let lane = job.queue as usize;
        let conflict = (first[lane]..i).rev().find(|&j| {
            let prior = &jobs[j];
            prior.queue == job.queue
                && ((job.draw_pass.is_some() && job.draw_pass == prior.draw_pass)
                    || prior.accesses.iter().any(|a| {
                        job.accesses.iter().any(|b| {
                            a.resource == b.resource
                                && !(a.mode == Read && b.mode == Read)
                                && a.offset.max(b.offset) < (a.offset + a.len).min(b.offset + b.len)
                        })
                    }))
        });
        if conflict.is_some() {
            first[lane] = i;
        }
        result.push(conflict);
    }
    result
}

fn check_local(jobs: &[Job]) {
    let steps = schedule(jobs).unwrap();
    let barriers: Vec<_> = steps.iter().map(|step| step.barrier()).collect();
    assert_eq!(barriers, reference_barriers(jobs), "{jobs:?}");
}
#[test]
fn same_queue_hazards_and_overlaps_inside_one_job() {
    let jobs = [
        job(Graphics, &[read(8, 0, 128)]),
        job(Graphics, &[read(8, 0, 128)]),
        job(Graphics, &[write(8, 127, 1), write(8, 127, 1)]),
        job(Graphics, &[write(8, 128, 1)]),
        job(Compute, &[write(8, 127, 2)]),
        job(Graphics, &[read(8, 127, 1)]),
        job(Graphics, &[read(8, 128, 1)]),
        job(Copy, &[write(3, u64::MAX - 8, 8)]),
        job(Copy, &[write(3, u64::MAX - 10, 7)]),
        draw(Compute, 11),
        draw(Compute, 11),
    ];
    assert_eq!(
        reference_barriers(&jobs),
        [
            None,
            None,
            Some(1),
            None,
            None,
            Some(2),
            None,
            None,
            Some(7),
            None,
            Some(9)
        ]
    );
    check_local(&jobs);
}

#[test]
fn local_and_foreign_orders_match_100000_all_pairs_batches() {
    let mut rng = Random(0xa619_c024_d08a_c751);
    for case in 0..100_000 {
        let n = 1 + rng.pick(15) as usize;
        let resources = 1 + rng.pick(8);
        let mut jobs = batch(&mut rng, n, resources, [1, 64, 256, 4096][case % 4], 8);
        for j in &mut jobs {
            if case % 3 == 0 {
                j.queue = Graphics;
            }
            if case % 5 == 0 {
                for a in &mut j.accesses {
                    a.len += 97;
                }
            }
            if case % 7 == 0 {
                for a in &mut j.accesses {
                    a.resource = u64::MAX - a.resource;
                    a.offset += 1 << 48;
                }
            }
        }
        check_local(&jobs);
        assert_eq!(waits(&jobs), all_pairs(&jobs), "case {case}");
    }
}

#[test]
#[ignore = "time on an otherwise idle machine with optimizations"]
fn eight_ranges_per_job() {
    use std::time::{Duration, Instant};
    let mut rng = Random(0x812a_0223_a024_a866);
    for (label, resources, span) in [("mixed", 64, 65536), ("dense", 1, 64)] {
        let mut jobs = batch(&mut rng, 5000, resources, span, 8);
        for j in &mut jobs {
            while j.accesses.len() < 8 {
                let a = read(rng.pick(resources), rng.pick(span), 1 + rng.pick(32));
                j.accesses.push(if rng.pick(3) == 0 {
                    Access { mode: Write, ..a }
                } else {
                    a
                });
            }
        }
        let expected = schedule(&jobs).unwrap();
        let mut samples = Vec::new();
        for _ in 0..41 {
            let start = Instant::now();
            let result = schedule(std::hint::black_box(&jobs)).unwrap();
            samples.push(start.elapsed());
            assert_eq!(expected, result);
        }
        samples.sort();
        println!(
            "{label} 5000 x 8 median {:?} p95 {:?} max {:?}",
            samples[20], samples[38], samples[40]
        );
        assert!(
            samples[20] < Duration::from_millis(5),
            "{label} missed target"
        );
    }
}
