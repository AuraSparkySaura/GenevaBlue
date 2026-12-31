//! geneva (20 Dec 2026): `live_tune = <file>`: settings changed while the title runs, from a file.
//!
//! The file holds `key = value` lines (`#` begins a comment). It is read again whenever it changes,
//! twice a second at most, from the title's first settings apply on. Every line whose value differs
//! from the one read before is applied and said in the log, so a session can be tuned from outside
//! while somebody plays, and the log's frame times answer each change.
//!
//! - a picture option by its key in the settings table, with or without `picture.` in front:
//!   applied as the menu applies it ([`super::menu::change`]), at once where the option allows it;
//! - `crowd_density`, `traffic_density` (0 to 1.5): [`crate::population`];
//! - `fade` (`title`, `whole`, `turn`): `larp_gpu::fade_ask`.
//!
//! The lines the file holds at the start are applied too, after the title's first apply. A key not
//! known, or a value its option does not take, is said and left out.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::{SETTINGS, menu, parse, state};

/// The `key = value` lines of `text`, comments and blank lines left out, `picture.` taken off.
pub(super) fn entries(text: &str) -> Vec<(String, String)> {
    text.lines()
        .filter_map(|line| {
            let line = line.split('#').next().unwrap_or("").trim();
            let (key, value) = line.split_once('=')?;
            let key = key.trim();
            let key = key.strip_prefix("picture.").unwrap_or(key);
            (!key.is_empty() && !value.trim().is_empty()).then(|| (key.to_owned(), value.trim().to_owned()))
        })
        .collect()
}

/// A density's value, if it is a number from 0 to 1.5.
pub(super) fn density(value: &str) -> Option<f32> {
    value.parse::<f32>().ok().filter(|v| (0.0..=1.5).contains(v))
}

/// Applies one line; what happened, for the log.
fn apply(key: &str, value: &str) -> String {
    match key {
        "crowd_density" | "traffic_density" => {
            let Some(v) = density(value) else {
                return "not a number from 0 to 1.5, left out".to_owned();
            };
            let status = if key == "crowd_density" {
                crate::population::set_crowd(Some(v));
                crate::population::crowd_status()
            } else {
                crate::population::set_traffic(Some(v));
                crate::population::traffic_status()
            };
            if status.is_empty() { "applied at once".to_owned() } else { status }
        }
        "fade" => {
            if larp_gpu::fade_ask(value) {
                "applied at once".to_owned()
            } else {
                "none of title, whole and turn, left out".to_owned()
            }
        }
        _ => {
            let Some(o) = SETTINGS.iter().position(|s| s.key == key) else {
                return "no such option, left out".to_owned();
            };
            let Some(pick) = parse(&SETTINGS[o], value) else {
                return "not one of the option's values, left out".to_owned();
            };
            let mut guard = state();
            let Some(s) = guard.as_mut() else {
                return "the settings are not read yet, left out".to_owned();
            };
            // (says itself what it did and when it takes effect)
            menu::change(s, o, pick);
            "given to the settings (the line above says when it takes effect)".to_owned()
        }
    }
}

/// For a trial of an option (`larp_gpu::trial`, kind `option`).
pub(super) fn trial(key: &str, value: &str) {
    if applied() {
        apply(key, value);
    }
}

fn applied() -> bool {
    state().as_ref().is_some_and(|s| s.applied)
}

fn watch(path: &Path) {
    let mut stamp = None;
    let mut read = false;
    let mut last: HashMap<String, String> = HashMap::new();
    loop {
        std::thread::sleep(Duration::from_millis(500));
        if !applied() {
            continue;
        }
        let now = std::fs::metadata(path).and_then(|m| m.modified()).ok();
        if read && now == stamp {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(path) else {
            continue;
        };
        (read, stamp) = (true, now);
        for (key, value) in entries(&text) {
            if last.get(&key) == Some(&value) {
                continue;
            }
            let said = apply(&key, &value);
            larp_core::outln!("settings       live: {key} = {value}: {said}");
            last.insert(key, value);
        }
    }
}

/// Begins to watch `path`, on a thread of its own.
pub(super) fn start(path: PathBuf) {
    larp_core::outln!("settings       live: {} is read again whenever it changes (live_tune)", path.display());
    let watching = move || {
        // geneva (27 Dec 2026): a look at a file twice a second, which nothing waits for.
        larp_gpu::helper_low();
        watch(&path)
    };
    if let Err(e) = std::thread::Builder::new().name("live tune".to_owned()).spawn(watching) {
        tracing::warn!(error = %e, "settings: the live tuning thread did not start");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_are_read_with_comments_and_the_picture_prefix_taken_off() {
        let text = "# tuning\npicture.lod_scale = 0.25\n\ncrowd_density=0.5 # fewer\nfade = whole\nno value =\n= 3\njunk\n";
        assert_eq!(
            entries(text),
            vec![
                ("lod_scale".to_owned(), "0.25".to_owned()),
                ("crowd_density".to_owned(), "0.5".to_owned()),
                ("fade".to_owned(), "whole".to_owned()),
            ]
        );
    }

    #[test]
    fn a_density_is_a_number_from_nought_to_one_and_a_half() {
        assert_eq!(density("0"), Some(0.0));
        assert_eq!(density("1.5"), Some(1.5));
        assert_eq!(density("1.6"), None);
        assert_eq!(density("-0.1"), None);
        assert_eq!(density("lots"), None);
        assert_eq!(density("NaN"), None);
    }

    #[test]
    fn a_key_not_known_or_a_value_not_taken_is_left_out() {
        assert!(apply("no_such_option", "1").contains("left out"));
        assert!(apply("crowd_density", "9").contains("left out"));
        assert!(apply("fade", "sideways").contains("left out"));
    }
}
