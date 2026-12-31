//! Convert recorded host uses once per list or foreign flight. All ordering
//! for untracked heap lookups and layout transitions stays with the old path.
use super::{HostList, PreludeNotes, Touch};
use crate::{barriers, queues};
use plan::{Access, Job, Mode};

// Textures and buffer copies have distinct identity domains. Renumber within
// this submission to avoid losing pointer bits or colliding with a sentinel.
#[derive(Default)]
struct Ids(std::collections::HashMap<(bool, usize), u64>);

impl Ids {
    fn id(&mut self, texture: bool, key: usize) -> u64 {
        let next = self.0.len() as u64;
        *self.0.entry((texture, key)).or_insert(next)
    }
    fn job(&mut self, queue: usize, t: &Touch) -> Job {
        let mut accesses = Vec::new();
        for (&key, usage) in &t.textures {
            let mode = if usage.write || usage.bracket {
                Mode::Write
            } else {
                Mode::Read
            };
            accesses.push(Access {
                resource: self.id(true, key),
                offset: 0,
                len: 1,
                mode,
            });
        }
        for (ranges, mode) in [
            (&t.reads, Mode::Read),
            (&t.steps, Mode::Read),
            (&t.writes, Mode::Write),
        ] {
            for (&key, spans) in ranges {
                let resource = self.id(false, key);
                for &(lo, hi) in spans {
                    if lo == hi {
                        continue;
                    }
                    accesses.push(Access {
                        resource,
                        offset: lo as u64,
                        len: hi.saturating_sub(lo) as u64,
                        mode,
                    });
                }
            }
        }
        // Some copies have no trustworthy byte footprint. Keep those uses
        // conservative even when it costs an extra execution boundary.
        for &key in t.held.iter().chain(&t.card).chain(&t.fills) {
            accesses.push(Access {
                resource: self.id(false, key),
                offset: 0,
                len: u64::MAX,
                mode: Mode::Write,
            });
        }
        Job {
            queue: queues::lane(queue),
            accesses,
            draw_pass: None,
        }
    }
}

pub(super) fn foreign(queue: usize, t: &Touch, flights: &[(u64, Option<&Touch>)], old: u64) -> u64 {
    if !queues::planned() || flights.is_empty() {
        return old;
    }
    let mut ids = Ids::default();
    let mut jobs = Vec::with_capacity(flights.len() + 1);
    let mut fences = Vec::with_capacity(flights.len());
    let mut floor = old;
    for &(fence, touch) in flights {
        if let Some(other) = touch {
            jobs.push(ids.job(queues::other(queue), other));
            fences.push(fence);
        } else {
            floor = floor.max(fence);
        }
    }
    jobs.push(ids.job(queue, t));
    match queues::required_fence(floor, &fences, &jobs) {
        Ok(value) => value,
        Err(e) => super::fail(format_args!("invalid recorded foreign range: {e}")),
    }
}

pub(super) fn local(
    queue: usize,
    runs: &[&HostList],
    firsts: &[usize],
    count: usize,
) -> Vec<usize> {
    if !queues::planned() || runs.len() < 2 {
        return Vec::new();
    }
    let mut ids = Ids::default();
    let jobs: Vec<_> = runs
        .iter()
        .map(|list| {
            let touch = Touch::of(
                std::slice::from_ref(list),
                None,
                &PreludeNotes::default(),
                0,
            );
            ids.job(queue, &touch)
        })
        .collect();
    match barriers::execution_cuts(&jobs, firsts, count) {
        Ok(cuts) => cuts,
        Err(e) => super::fail(format_args!("invalid recorded local range: {e}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::queues::{COMPUTE, GRAPHICS};

    #[test]
    fn footprints_preserve_known_orders_and_separate_domains() {
        let mut writer = Touch::default();
        writer.writes.insert(7, vec![(1, 33)]);
        let mut reader = Touch::default();
        reader.reads.insert(7, vec![(32, 70)]);
        let mut next = Touch::default();
        next.reads.insert(7, vec![(33, 70)]);
        let mut image = Touch::default();
        image.textures.insert(
            7,
            super::super::TexUse {
                write: true,
                bracket: false,
            },
        );
        let mut ids = Ids::default();
        for target in [&reader, &next, &image] {
            let old = if super::super::meet_options(&writer, target, false, false).order {
                12
            } else {
                0
            };
            let jobs = [ids.job(COMPUTE, &writer), ids.job(GRAPHICS, target)];
            assert_eq!(queues::required_fence(0, &[12], &jobs).unwrap(), old);
            assert_eq!(queues::required_fence(13, &[12], &jobs).unwrap(), 13);
        }
        let jobs = [
            ids.job(GRAPHICS, &writer),
            ids.job(GRAPHICS, &next),
            ids.job(GRAPHICS, &reader),
        ];
        assert_eq!(barriers::execution_cuts(&jobs, &[0, 2, 3], 4).unwrap(), [3]);
    }

    #[test]
    fn recorded_fog_lists_keep_every_command_and_original_fence() {
        let input = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/data/fog-commands.tsv"
        ))
        .unwrap();
        let lines: Vec<_> = input.lines().collect();
        assert_eq!(lines.len(), 768);
        let mut jobs = Vec::new();
        let mut firsts = Vec::new();
        for (i, call) in lines.iter().enumerate() {
            if call.starts_with("SetComputeRootUnorderedAccessView") {
                assert!(call.ends_with("\tsky"));
                firsts.push(i - 5);
                jobs.push(Job {
                    queue: plan::Queue::Graphics,
                    draw_pass: None,
                    accesses: vec![Access {
                        resource: 1,
                        offset: 0,
                        len: 1,
                        mode: Mode::Write,
                    }],
                });
            }
        }
        assert_eq!(jobs.len(), 64);
        let cuts = barriers::execution_cuts(&jobs, &firsts, lines.len()).unwrap();
        assert_eq!(cuts, firsts[1..]);
        let replay = |cuts: &[usize]| {
            let mut seq = Vec::new();
            let mut start = 0;
            for end in [24, 120, 384, 768] {
                for piece in barriers::pieces(&lines, start, end, cuts) {
                    assert!(!piece.is_empty());
                    seq.extend_from_slice(piece);
                }
                seq.push("signal");
                start = end;
            }
            seq
        };
        assert_eq!(replay(&[]), replay(&cuts));
    }
}
