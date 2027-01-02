/// geneva (2 Jan 2027): what the card's queues hold at a stand, taken without waiting for a lock (whoever holds one may be the
/// thread that waits for the card).
///
/// A title stood still for good on another PC, at its first pictures of the world. Its log named the submissions the card had not
/// finished and not why: a queue may be in a program that does not end, or stand at a wait for another queue.
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub(crate) struct Stands {
    /// Of each fence, by [`FENCES`]: the value signalled last and the one the card has reached.
    sent: [u64; 5],
    reached: [u64; 5],
    /// What each queue was told to wait for last, by [`TOLD`]; a wait that was met before it was told counts as told.
    told: [u64; 5],
}

/// The fences of [`Stands`]: the two host queues', the copy queue's, the one behind the tile mappings on the drawing queue, and the one
/// behind the page mapped ahead of each send to the compute queue ([`PAGE`]). That one a value ahead of the compute queue's: the card
/// is in the lists of that send; level with it and both behind: the mapping itself stands, or a wait ahead of it.
const FENCES: [&str; 5] = ["drawing queue", "compute queue", "copy queue", "tile mappings", "page ahead of compute work"];
/// Who was told to wait for which of them.
const TOLD: [(usize, usize); 5] = [(0, 2), (1, 2), (0, 1), (1, 0), (2, 3)];

/// A value behind each page mapped ahead of a send to the compute queue (`Host::fresh_addresses`), where lists are marked too.
static PAGE: OnceLock<Option<ID3D12Fence>> = OnceLock::new();
static PAGE_SENT: AtomicU64 = AtomicU64::new(0);

impl Stands {
    /// A wait that stands now, as the pair of [`TOLD`]: its value was told and is not reached. (The queue may still be at work
    /// ahead of it.)
    fn open(&self) -> impl Iterator<Item = (usize, usize, u64)> {
        let (told, reached) = (self.told, self.reached);
        TOLD.into_iter().zip(told).filter_map(move |((who, fence), value)| (value > reached[fence]).then_some((who, fence, value)))
    }

    /// The card has run all it was sent.
    pub(crate) fn idle(&self) -> bool {
        self.sent.iter().zip(&self.reached).all(|(sent, reached)| reached >= sent)
    }

    /// The card is lost: its fences read as the highest value there is.
    pub(crate) fn lost(&self) -> bool {
        self.reached[0] == u64::MAX
    }

    /// Whether nothing has ended since `before`, with work left to do.
    pub(crate) fn same(&self, before: &Stands) -> bool {
        !self.idle() && self.reached == before.reached
    }

    pub(crate) fn lines(&self) -> Vec<String> {
        let at = |i: usize| format!("{} {} of {}", FENCES[i], self.reached[i], self.sent[i]);
        let told = (0..FENCES.len()).filter(|&i| i < 4 || self.sent[i] > 0);
        let mut lines = vec![format!("card: reached {}", told.map(at).collect::<Vec<_>>().join(", "))];
        if self.idle() {
            lines.push("card: it has run everything it was sent: it waits for the title, not the title for it".into());
            return lines;
        }
        let waits: Vec<String> = self
            .open()
            .map(|(who, fence, value)| {
                let sent = if value > self.sent[fence] { ", WHICH WAS NEVER SENT" } else { "" };
                format!("the {} for the {}'s {value}{sent}", FENCES[who], FENCES[fence])
            })
            .collect();
        lines.push(if waits.is_empty() {
            "card: no queue was told to wait for anything that is still to come: it is at work, or its driver stands".into()
        } else {
            format!("card: told to wait and not met yet: {}", waits.join("; "))
        });
        lines
    }
}

impl Host {
    /// Where the card's queues stand ([`Stands`]). None of the locks is waited for: what is locked reads as not told.
    pub(crate) fn stands(&self) -> Stands {
        let tried = |m: &Mutex<[u64; 2]>| m.try_lock().map_or([0; 2], |v| *v);
        let (copies, others) = (tried(&self.copy_waited), tried(&self.waited));
        let sent = |v: &std::sync::atomic::AtomicU64| v.load(Ordering::Acquire);
        Stands {
            sent: [
                sent(&self.signalled[0]),
                sent(&self.signalled[1]),
                sent(&self.copy_sent),
                sent(&self.tiles_sent),
                PAGE_SENT.load(Ordering::Acquire),
            ],
            reached: [
                fence_value(&self.fences[0]),
                fence_value(&self.fences[1]),
                fence_value(&self.copy_fence),
                fence_value(&self.tiles_fence),
                PAGE.get().and_then(Option::as_ref).map_or(0, fence_value),
            ],
            told: [copies[0], copies[1], others[0], others[1], sent(&self.tiles_waited)],
        }
    }

    /// Called behind a page mapped on the compute queue, by the thread that sends.
    pub(crate) fn behind_the_page(&self) {
        if !larp_core::config::active().list_marks.unwrap_or(false) {
            return;
        }
        // SAFETY: plain object creation.
        let fence = PAGE.get_or_init(|| unsafe { self.device.CreateFence(0, D3D12_FENCE_FLAG_NONE) }.ok());
        let Some(fence) = fence else { return };
        let value = PAGE_SENT.load(Ordering::Relaxed) + 1;
        // SAFETY: our queue and our fence.
        if unsafe { self.queues[crate::queues::COMPUTE].Signal(fence, value) }.is_ok() {
            PAGE_SENT.store(value, Ordering::Release);
        }
    }
}

/// What the report of a stand says of the card (`crate::stall::say`).
pub(crate) fn card_report() -> Vec<String> {
    let Some(host) = host() else { return Vec::new() };
    let stands = host.stands();
    if stands.lost() {
        return vec!["card: lost".into()];
    }
    let mut lines = stands.lines();
    if !stands.idle() {
        lines.extend(first_unfinished());
    }
    lines
}

/// The submission each host queue stands in: its first that has not finished, with how far its lists came where they say so
/// (`list_marks`, `crate::marks`) and the programs of the one the card is in, or of the first where they do not.
pub(crate) fn first_unfinished() -> Vec<String> {
    let Ok(line) = RUNTIME.line.try_lock() else {
        return vec!["card: the line of submissions is locked".into()];
    };
    let flights = flights_of(&line);
    let mut lines = Vec::new();
    for queue in [crate::queues::GRAPHICS, crate::queues::COMPUTE] {
        let mut on = flights.iter().filter(|f| f.queue == queue);
        let Some(first) = on.next() else { continue };
        let mut states: Vec<&str> = Vec::new();
        let mut in_it = None;
        for (k, &n) in first.order.iter().enumerate() {
            let Some(list) = first.lists.get(n).map(crate::list::Detached::host) else { continue };
            let state = crate::marks::state(list.mark.load(Ordering::Relaxed));
            states.push(state.trim_start_matches(", "));
            if in_it.is_none() && state != crate::marks::ENDED {
                in_it = Some((k, list));
            }
        }
        let mut text = format!(
            "card: the {} stands in submission {} (to {}), sent {:.0} s ago, with {} lists; {} more behind it",
            FENCES[queue],
            first.number,
            first.fence,
            first.put.elapsed().as_secs_f64(),
            first.order.len(),
            on.count()
        );
        if states.iter().any(|s| !s.is_empty()) {
            text.push_str(&format!("; its lists: {}", counted(&states)));
        }
        if let Some((k, list)) = in_it {
            // (Recorded by now: nobody holds it for long.)
            if let Ok(pipelines) = list.pipelines.try_lock() {
                text.push_str(&format!("; list {} runs {:?}", k + 1, *pipelines));
            }
        }
        lines.push(text);
    }
    if lines.is_empty() {
        lines.push("card: no submission is under way".into());
    }
    lines
}

/// `states` in their order, each run of the same said once with its length.
fn counted(states: &[&str]) -> String {
    states.chunk_by(|a, b| a == b).map(|run| format!("{} {}", run.len(), run[0])).collect::<Vec<_>>().join(", ")
}

#[cfg(test)]
mod stand_tests {
    use super::*;

    #[test]
    fn a_stand_says_who_waits_for_whom() {
        let all = Stands { sent: [9, 4, 7, 2, 0], reached: [9, 4, 7, 2, 0], told: [7, 7, 4, 9, 2] };
        assert!(all.idle() && !all.same(&all));
        assert_eq!(all.lines().len(), 2);
        assert!(!all.lines()[0].contains(FENCES[4]), "said only where it is signalled");
        // The drawing queue waits for copies that wait for the tiles it maps itself.
        let ring = Stands { sent: [9, 4, 7, 3, 4], reached: [8, 4, 6, 2, 4], told: [7, 0, 4, 8, 3] };
        assert!(!ring.idle() && ring.same(&ring));
        let said = ring.lines().join("\n");
        assert!(said.contains("the drawing queue for the copy queue's 7; the copy queue for the tile mappings's 3"), "{said}");
        assert!(!said.contains("NEVER SENT") && said.contains("page ahead of compute work 4 of 4"), "{said}");
        let never = Stands { sent: [9, 4, 7, 3, 0], reached: [8, 4, 7, 3, 0], told: [8, 0, 4, 8, 3] };
        assert!(never.lines()[1].contains("the copy queue's 8, WHICH WAS NEVER SENT"), "{:?}", never.lines());
        // At work, with no wait open.
        let works = Stands { sent: [9, 4, 7, 3, 0], reached: [8, 4, 7, 3, 0], told: [7, 0, 4, 8, 3] };
        assert!(works.lines()[1].contains("at work"), "{:?}", works.lines());
    }

    #[test]
    fn lists_in_the_same_state_are_said_once() {
        assert_eq!(counted(&["ended", "ended", "THE CARD WAS IN IT", "not begun by the card"]), "2 ended, 1 THE CARD WAS IN IT, 1 not begun by the card");
        assert_eq!(counted(&[]), "");
    }
}
