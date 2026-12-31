//! geneva (20 Dec 2026): in PengVIn this arms two hardware write watchpoints over Linux's `perf_event_open`,
//! for the `listen` diagnosis only. There is no such thing on this host, so the watch says what it would
//! have watched and does nothing.

pub(super) fn watch(_base: usize) {
    match crate::turn::watch_targets() {
        Some((what, points)) => tracing::warn!(
            target: "rico::listen",
            what,
            first = format_args!("{:#x}", points[0]),
            second = format_args!("{:#x}", points[1]),
            "listen: hardware watchpoints are not available on this host, nothing is watched"
        ),
        None => tracing::warn!(target: "rico::listen", "listen: nothing to watch yet"),
    }
}
