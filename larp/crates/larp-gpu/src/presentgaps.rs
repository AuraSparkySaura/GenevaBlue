//! The time between the pictures shown, measured where every Present returns.
//!
//! Frame generation is judged by how evenly its pictures come, and the frame rate does not say:
//! thirty pictures a second in pairs a few milliseconds apart look like fifteen. `present_gaps =
//! 1`: with each report a line of the gaps since the one before: how many pictures, the gap in
//! the middle, the gap 95 of 100 stay under, the longest, and how many came back to back (under
//! half the middle gap) or late (over one and a half times it). Off unless set: it measures, it
//! changes nothing.
//!
//! The moment is the return of Present on the thread that called it, for the title's pictures and
//! the generated ones alike (`host::presented`). It is not the moment the screen shows the
//! picture, which follows at the screen's next refresh.

use std::sync::{Mutex, OnceLock};
use std::time::Instant;

/// The last picture's moment, and the gaps since the last report in microseconds.
static GAPS: Mutex<(Option<Instant>, Vec<u32>)> = Mutex::new((None, Vec::new()));

pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| larp_core::config::active().present_gaps.unwrap_or(false))
}

/// A picture was shown (a Present returned).
pub(crate) fn shown() {
    if !on() {
        return;
    }
    let now = Instant::now();
    let mut gaps = GAPS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(before) = gaps.0.replace(now) {
        let gap = now.duration_since(before).as_micros().min(u128::from(u32::MAX)) as u32;
        gaps.1.push(gap);
    }
}

/// Keep the last timestamp across reports. Each gap counts the picture at its end.
pub(crate) fn report() -> Option<String> {
    if !on() {
        return None;
    }
    let mut taken = std::mem::take(&mut GAPS.lock().unwrap_or_else(|e| e.into_inner()).1);
    line(&mut taken)
}

/// What is said of `gaps` (microseconds; sorted here).
fn line(gaps: &mut [u32]) -> Option<String> {
    if gaps.is_empty() {
        return None;
    }
    gaps.sort_unstable();
    let n = gaps.len();
    // Averaging both middle gaps keeps a short/long pair from setting its own
    // "normal" interval to the shorter gap. Use nearest rank for the tail.
    let middle = (f64::from(gaps[(n - 1) / 2]) + f64::from(gaps[n / 2])) / 2.0;
    let most = gaps[n - 1 - n / 20];
    let longest = gaps[n - 1];
    let together = gaps.iter().filter(|&&g| f64::from(g) < middle * 0.5).count();
    let late = gaps.iter().filter(|&&g| f64::from(g) > middle * 1.5).count();
    let seconds = gaps.iter().map(|&g| f64::from(g)).sum::<f64>() / 1e6;
    Some(format!(
        "pictures shown: {} in {seconds:.2} s; gaps middle {:.1} ms, 95% under {:.1}, longest {:.1}; {together} back to back (under half the middle gap), {late} late (over one and a half times it)",
        n,
        middle / 1e3,
        f64::from(most) / 1e3,
        f64::from(longest) / 1e3,
    ))
}

#[cfg(test)]
mod tests {
    use super::line;

    #[test]
    fn even_pictures_have_none_back_to_back_and_none_late() {
        let mut gaps = vec![40_000; 25];
        let said = line(&mut gaps).unwrap();
        assert_eq!(said, "pictures shown: 25 in 1.00 s; gaps middle 40.0 ms, 95% under 40.0, longest 40.0; 0 back to back (under half the middle gap), 0 late (over one and a half times it)");
    }

    #[test]
    fn pictures_in_pairs_show_as_back_to_back_and_late_though_their_number_is_the_same() {
        // A generated picture 5 ms after the title's, then 75 ms to the next: the same 25 a second.
        let mut gaps: Vec<u32> = (0..24).map(|i| if i % 2 == 0 { 5_000 } else { 75_000 }).collect();
        let said = line(&mut gaps).unwrap();
        assert!(said.starts_with("pictures shown: 24 in 0.96 s; gaps middle 40.0 ms, 95% under 75.0, longest 75.0; 12 back to back"), "{said}");
        assert!(said.ends_with("12 late (over one and a half times it)"), "{said}");
    }

    #[test]
    fn one_stall_among_even_pictures_is_one_late_gap() {
        let mut gaps = vec![40_000; 20];
        gaps.push(310_000);
        gaps.push(8_000);
        let said = line(&mut gaps).unwrap();
        assert!(said.contains("longest 310.0; 1 back to back (under half the middle gap), 1 late"), "{said}");
    }

    #[test]
    fn a_stall_that_fills_a_whole_report_is_still_visible() {
        assert_eq!(line(&mut []), None);
        let said = line(&mut [1_191_300]).unwrap();
        assert!(said.starts_with("pictures shown: 1 in 1.19 s;"), "{said}");
        assert!(said.contains("longest 1191.3"), "{said}");
    }

    #[test]
    fn the_95th_percentile_includes_a_slow_frame_in_a_short_window() {
        let mut gaps = [120_000; 9];
        gaps[2] = 260_000;
        assert!(line(&mut gaps).unwrap().contains("95% under 260.0"));
    }
}
