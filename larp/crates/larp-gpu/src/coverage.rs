//! Diagnostics for the interval between preparing and recording a draw.
//! Associate each issue with the preceding preparation on that list generation.
//! A preparation alone is not proof that a draw was recorded.
use super::{HostList, HostPipeline, Quad};

fn describe(raw: Option<u64>, requested: Option<Quad>, selected: Option<u32>) -> String {
    let mask = raw.map_or_else(|| "unset".to_owned(), |v| format!("{v:016x}"));
    let request = match (raw, requested) {
        (None, _) => "pipeline".to_owned(),
        (_, Some(Quad::Whole)) => "whole".to_owned(),
        (_, Some(Quad::Pixels(bits, partial))) => format!("{bits:x} partial={partial}"),
        _ => "unknown".to_owned(),
    };
    let used = selected.map_or_else(|| "base".to_owned(), |bits| format!("variant:{bits:x}"));
    format!("mask={mask} requested={request} selected={used}")
}

// Keep auxiliary metadata out of the operation index used by target comparisons.
fn metadata(list: &HostList, text: impl FnOnce() -> String) {
    crate::capture::keep_last_op(|| crate::capture::op(std::ptr::from_ref(list) as usize, text));
}

pub(super) fn prepared(
    list: &HostList,
    base: &HostPipeline,
    selected: &HostPipeline,
    raw: Option<u64>,
    requested: Option<Quad>,
    bits: u32,
) {
    metadata(list, || {
        let stages = base
            .stages
            .iter()
            .map(|stage| stage.shader.hash.as_str())
            .collect::<Vec<_>>()
            .join("+");
        let applied = (!std::ptr::eq(base, selected)).then_some(bits);
        format!(
            "COVERAGE prepare id={} stages={stages} samples={} sample_mask={:08x} {}",
            list.id(),
            base.samples,
            base.sample_mask,
            describe(raw, requested, applied)
        )
    });
}

pub(super) fn issued(list: &HostList, kind: &str, alternate: bool) {
    metadata(list, || {
        format!(
            "COVERAGE issued id={} kind={kind} alternate={alternate}",
            list.id()
        )
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coverage_distinguishes_requested_masks_from_actual_selection() {
        assert_eq!(
            describe(None, None, None),
            "mask=unset requested=pipeline selected=base"
        );
        assert_eq!(
            describe(Some(u64::MAX), Some(Quad::Whole), None),
            "mask=ffffffffffffffff requested=whole selected=base"
        );
        for pattern in 0..16 {
            let raw = (0..4)
                .filter(|i| pattern & (1 << i) != 0)
                .fold(0u64, |bits, i| bits | (65535u64 << (16 * i)));
            let requested = Some(Quad::Pixels(pattern, false));
            let fallback = describe(Some(raw), requested, None);
            assert!(fallback.ends_with("selected=base"));
            let applied = describe(Some(raw), requested, Some(pattern));
            assert!(applied.ends_with(&format!("selected=variant:{pattern:x}")));
        }
        assert!(describe(Some(1), Some(Quad::Pixels(1, true)), Some(1)).contains("partial=true"));
    }
}
