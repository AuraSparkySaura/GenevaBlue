//! The caller already measures total wall time. Separate time spent acquiring
//! the list from time holding it. Do no logging while the state is locked.
use std::sync::Mutex;
use std::time::{Duration, Instant};

const SLOW: Duration = Duration::from_millis(50);

#[derive(Debug)]
struct Sample {
    start: Instant,
    acquired: Instant,
    end: Instant,
}

impl Sample {
    fn slow_parts(&self) -> Option<(Duration, Duration)> {
        (self.end.duration_since(self.start) >= SLOW).then(|| {
            (
                self.acquired.duration_since(self.start),
                self.end.duration_since(self.acquired),
            )
        })
    }
}

fn measure<L, S>(
    list: &L,
    state: &Mutex<S>,
    work: impl FnOnce(&L, &mut S),
    mut now: impl FnMut() -> Instant,
) -> Sample {
    let start = now();
    let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
    let acquired = now();
    work(list, &mut guard);
    drop(guard);
    Sample {
        start,
        acquired,
        end: now(),
    }
}

pub(super) fn record<F>(list: &crate::host::HostList, state: &Mutex<crate::draw::State>, work: F)
where
    F: FnOnce(&crate::host::HostList, &mut crate::draw::State),
{
    let before = crate::queue::presented();
    let id = list.id();
    let sample = measure(list, state, work, Instant::now);
    crate::copystat::recorded(sample.start);
    if let Some((lock, body)) = sample.slow_parts() {
        tracing::warn!(
            list_id = id,
            presents_before = before,
            presents_after = crate::queue::presented(),
            thread = ?std::thread::current().id(),
            operation = std::any::type_name::<F>(),
            lock_us = lock.as_micros() as u64,
            body_us = body.as_micros() as u64,
            "slow list call"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timing_boundaries_keep_one_operation_and_release_before_reporting() {
        for (wait, held, slow) in [
            (0, 0, false),
            (49, 0, false),
            (0, 50, true),
            (49, 1, true),
            (750, 2, true),
            (1, 1100, true),
        ] {
            let start = Instant::now();
            let state = Mutex::new(0);
            let mut readings = [(0, false), (wait, true), (wait + held, false)].into_iter();
            let sample = measure(
                &7,
                &state,
                |value, out| *out += *value,
                || {
                    let (elapsed, locked) = readings.next().unwrap();
                    assert_eq!(state.try_lock().is_err(), locked);
                    start + Duration::from_millis(elapsed)
                },
            );
            assert_eq!(readings.next(), None);
            assert_eq!(*state.lock().unwrap(), 7);
            let parts = sample
                .slow_parts()
                .map(|(a, b)| (a.as_millis(), b.as_millis()));
            assert_eq!(parts, slow.then_some((u128::from(wait), u128::from(held))));
        }
    }

    #[test]
    fn blocked_list_cannot_execute_before_release() {
        let state = Mutex::new(Vec::new());
        let mut owner = state.lock().unwrap();
        let (tx, rx) = std::sync::mpsc::sync_channel(0);
        std::thread::scope(|scope| {
            let state_ref = &state;
            let task = scope.spawn(move || {
                let mut first = true;
                measure(
                    &2,
                    state_ref,
                    |n, v| v.push(*n),
                    || {
                        let t = Instant::now();
                        if std::mem::take(&mut first) {
                            tx.send(()).unwrap();
                        }
                        t
                    },
                )
            });
            rx.recv_timeout(Duration::from_secs(5)).unwrap();
            owner.push(1);
            let release = Instant::now();
            drop(owner);
            let sample = task.join().unwrap();
            assert!(sample.start <= release && release <= sample.acquired);
            assert!(sample.acquired <= sample.end);
        });
        assert_eq!(*state.lock().unwrap(), [1, 2]);
    }
}
