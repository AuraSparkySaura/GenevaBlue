//! Shared value rules. Consumers receive validated choices even when they
//! defer device-specific work until an adapter is available.
use anyhow::{Result, bail, ensure};
use std::path::{Path, PathBuf};

pub(super) fn resolve(v: &str, reference: Option<&Path>) -> Result<PathBuf> {
    ensure!(!v.is_empty(), "expected a nonempty path");
    if let Some(tail) = v.strip_prefix("@reference\\") {
        return Ok(reference
            .ok_or_else(|| anyhow::anyhow!("requires --reference or GENEVA_REFERENCE"))?
            .join(tail));
    }
    // From the program's own folder: a settings file that is handed on with it.
    if let Some(tail) = v.strip_prefix("@here\\") {
        return Ok(beside_the_program(tail)?);
    }
    if v == "@run\\compile-journal.txt" {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos();
        let home = std::env::var_os("USERPROFILE").ok_or_else(|| anyhow::anyhow!("@run needs USERPROFILE"))?;
        return Ok(PathBuf::from(home)
            .join("geneva")
            .join("runs")
            .join(format!("{stamp}-{}-play", std::process::id()))
            .join("compile-journal.txt"));
    }
    ensure!(!v.starts_with('@'), "unknown path prefix");
    Ok(PathBuf::from(v))
}
/// `name` in the folder the program lies in.
pub fn beside_the_program(name: &str) -> std::io::Result<PathBuf> {
    Ok(std::env::current_exe()?.parent().unwrap_or(Path::new(".")).join(name))
}
pub(super) fn flag(v: &str) -> Result<bool> {
    match v {
        "1" | "on" | "true" => Ok(true),
        "0" | "off" | "false" => Ok(false),
        _ => bail!("expected 0, 1, off, on, false or true"),
    }
}
pub(super) fn presence(v: &str) -> Result<bool> {
    // The play launcher explicitly passes an empty device removal variable.
    if v.is_empty() { Ok(true) } else { flag(v) }
}
pub(super) fn choice(v: &str, names: &str) -> Result<String> {
    ensure!(names.split('|').any(|n| n == v), "expected one of {names}");
    Ok(v.to_owned())
}
pub(super) fn bounded<T>(v: &str, min: T, max: T) -> Result<T>
where
    T: std::str::FromStr + PartialOrd + std::fmt::Display,
{
    match v.parse::<T>() {
        Ok(n) if n >= min && n <= max => Ok(n),
        _ => bail!("expected a number from {min} to {max}"),
    }
}
pub(super) fn deadzone(v: &str) -> Result<f32> {
    let n = bounded(v, 0.0, 0.9)?;
    ensure!(n < 0.9, "expected a dead zone below 0.9");
    Ok(n)
}
fn ranges(v: &str, max: u8) -> bool {
    v.is_empty()
        || v.split(',').all(|part| {
            let (lo, hi) = part.split_once('-').unwrap_or((part, part));
            matches!((lo.parse::<u8>(),hi.parse::<u8>()),(Ok(a),Ok(b)) if a<=b && b<=max)
        })
}
fn hex(s: &str) -> bool {
    !s.is_empty() && s.len() <= 16 && s.bytes().all(|b| b.is_ascii_hexdigit())
}
fn dims(v: &str) -> bool {
    matches!(v, "1280x720" | "1920x1080" | "2560x1440" | "3840x2160")
}
fn slot(v: &str) -> bool {
    v.strip_prefix('s')
        .and_then(|v| v.split_once('+'))
        .is_some_and(|(s, d)| s.parse::<u8>().is_ok() && d.parse::<u32>().is_ok())
}
fn picks(v: &str) -> bool {
    let mut parts = v.split(':');
    parts.next().is_some_and(hex)
        && parts
            .next()
            .and_then(|s| s.strip_prefix('u'))
            .is_some_and(|s| s.parse::<u32>().is_ok())
        && parts.next().is_some_and(slot)
        && parts
            .next()
            .is_some_and(|s| s.split(',').all(|n| n.parse::<u32>().is_ok()))
        && parts.next().is_none_or(|s| {
            s.split_once('@')
                .is_some_and(|(view, n)| slot(view) && n.parse::<u32>().is_ok())
        })
        && parts.next().is_none()
}
fn view(v: &str) -> bool {
    slot(v)
        || v.strip_prefix('u')
            .or_else(|| v.strip_prefix("root"))
            .is_some_and(|n| n.parse::<u32>().is_ok())
}
fn follow(s: &str) -> Option<()> {
    let (s, count) = if let Some((s, repeat)) = s.split_once('^') {
        let (n, stride) = repeat.split_once('/')?;
        stride.parse::<u64>().ok()?;
        (s, n.parse::<u64>().ok().filter(|n| *n != 0)?)
    } else {
        (s, 1)
    };
    let s = if let Some((s, len)) = s.split_once('#') {
        len.parse::<u64>().ok().filter(|n| *n != 0)?;
        s
    } else {
        s
    };
    let (target, s) = s.split_once('@')?;
    let s = if let Some((s, scale)) = s.split_once('*') {
        scale.parse::<u64>().ok()?;
        s
    } else {
        s
    };
    if target == "heap" {
        let (user, rest) = s.strip_prefix('u')?.split_once('&')?;
        let (mask, rest) = rest.split_once(">>")?;
        let (shift, element) = rest.split_once('&')?;
        user.parse::<u32>().ok()?;
        mask.parse::<u32>().ok()?;
        element.parse::<u32>().ok()?;
        shift.parse::<u32>().ok().filter(|s| *s < 32)?;
        return (count == 1).then_some(());
    }
    let (src, s) = s.split_once('.')?;
    let s = if let Some((s, mask)) = s.split_once('&') {
        mask.parse::<u64>().ok()?;
        s
    } else {
        s
    };
    let word = if let Some((s, shift)) = s.split_once(">>") {
        shift.parse::<u32>().ok().filter(|n| *n < 32)?;
        s
    } else {
        s
    };
    word.parse::<u32>().ok()?;
    ((target == "slot" || view(target)) && view(src)).then_some(())
}
pub(super) fn checked(v: &str, kind: &str) -> Result<String> {
    let list = || v.split(',').map(str::trim);
    let valid = match kind {
        "frames" => list().all(|n| n.parse::<u64>().is_ok_and(|n| n > 0)),
        "display" => dims(v),
        "size" => dims(v) || v == "1664x936",
        "preset" => {
            v.parse::<u32>().is_ok() || matches!(v.as_bytes(), [b'A'..=b'O'] | [b'a'..=b'o'])
        }
        "types" => ranges(v, 15),
        "phases" => ranges(v, 255),
        "follows" => list().all(|entry| {
            let mut parts = entry.split(':');
            parts.next().is_some_and(hex) && parts.all(|f| follow(f).is_some())
        }),
        "picks" => picks(v),
        "distances" => list().all(|s| {
            s.split_once(':').is_some_and(|(t, d)| {
                matches!(t, "1" | "2" | "3" | "4" | "12" | "13")
                    && d.parse::<f32>().is_ok_and(|d| d.is_finite() && d >= 1.0)
            })
        }),
        "plants" => {
            matches!(list().map(str::parse::<f32>).collect::<Result<Vec<_>,_>>().as_deref(),Ok(n) if n.len() == 3 && n.iter().all(|n| n.is_finite() && *n >= 0.0))
        }
        "view" => {
            let pair = |s: &str| s.split_once(':').and_then(|(a, b)| Some((a.trim().parse::<f32>().ok()?, b.trim().parse::<f32>().ok()?)));
            (3..=5).contains(&list().count()) && list().all(|s| pair(s).is_some_and(|(a, b)| a > 0.0 && b >= a && b.is_finite()))
        }
        "fog" => {
            matches!(list().map(str::parse::<f32>).collect::<Result<Vec<_>,_>>().as_deref(),Ok([a,b]) if a.is_finite() && b.is_finite() && *a>=0. && *b>=*a+1.)
        }
        "kinds" => list().all(|s| {
            matches!(
                s,
                "mesh" | "draw" | "indexed" | "draws" | "dispatch" | "all" | "0" | "1" | "2" | "10"
            )
        }),
        "flags" => list().all(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')),
        "filter" => !v.is_empty() && tracing_subscriber::EnvFilter::try_new(v).is_ok(),
        "pairs" => list().all(|s| {
            s.split_once(':')
                .is_some_and(|(a, b)| hex(a) && hex(b) && a.len() == 16 && b.len() == 16)
        }),
        "programs" => list().all(|s| {
            let s = s.strip_suffix(":c").unwrap_or(s);
            let s = s.strip_prefix("0x").unwrap_or(s);
            hex(s) && matches!(s.len(), 8 | 16)
        }),
        "crop" => {
            matches!(list().map(str::parse::<f32>).collect::<Result<Vec<_>,_>>().as_deref(),Ok([x,y,w,h]) if *x>=0. && *y>=0. && *w>0. && *h>0. && x+w<=1. && y+h<=1.)
        }
        "mask" | "nonzero_mask" => v
            .strip_prefix("0x")
            .map_or_else(|| v.parse::<u32>(), |s| u32::from_str_radix(s, 16))
            .is_ok_and(|n| n != 0 || kind == "mask"),
        "sharp" => v == "off" || bounded::<f64>(v, 0., 1.).is_ok(),
        "hashes" => list().all(|s| hex(s) && s.len() == 16),
        "seconds" => list().all(|s| {
            s.parse::<f64>()
                .is_ok_and(|d| std::time::Duration::try_from_secs_f64(d).is_ok())
        }),
        "levels" => matches!(
            v,
            "0" | "1" | "2" | "3" | "full" | "1 level down" | "2 levels down" | "3 levels down"
        ),
        "arg" => !v.is_empty(),
        _ => false,
    };
    ensure!(valid, "invalid {kind} value");
    Ok(v.to_owned())
}

/// The same range is used by startup and the detail controller tests.
pub fn detail_asked(text: &str) -> Option<f32> {
    bounded(text.trim(), 0.1, 1.0).ok()
}
