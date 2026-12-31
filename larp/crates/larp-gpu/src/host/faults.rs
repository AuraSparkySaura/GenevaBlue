/// For adapters without device-removed data (the software one): the last
/// commands each list of the failed submission noted (with
/// `d3d12_dred`).
fn last_notes(runs: &[&HostList]) -> String {
    let mut text = String::new();
    for (i, r) in runs.iter().enumerate() {
        let notes = r.notes.lock().unwrap_or_else(|e| e.into_inner());
        for (n, _) in notes.iter().rev().take(6).rev() {
            text.push_str(&format!("; list {i} of {}, of its {}: {n}", runs.len(), notes.len()));
        }
    }
    text
}

/// Where the faulting address `va` lies against a range `(start, bytes)` a
/// command reads.
fn fault_in(va: u64, (start, bytes): (u64, u64)) -> String {
    let end = start + bytes;
    if va < start {
        format!(" (fault {:#x} below its source)", start - va)
    } else if va < end {
        format!(" (fault at source +{:#x})", va - start)
    } else {
        format!(" (fault {:#x} past its source's end)", va - end)
    }
}

/// The commands that may have been running where a list stopped at
/// command `done`: those between the barriers around it (work between
/// barriers overlaps on the GPU), by kind, and what the markers just
/// before them say (`HostList::note_op`, `HostList::note_program`: with
/// device-removed data on).
///
/// geneva: `copy` is the title range of the copy nearest below the fault.
/// After the detailed commands come every command between the barriers by
/// its program (the text in the marker's first brackets) with a count, and
/// the commands whose marker names an address inside `copy`: one run
/// showed two of some thirty draws that could have been running, and
/// skipping the program they named only moved the fault.
fn in_flight(
    history: &[D3D12_AUTO_BREADCRUMB_OP],
    markers: &[(u32, String)],
    done: usize,
    copy: Option<(u64, u64)>,
) -> String {
    if dred_labels_only() {
        let said = |i: usize| markers.iter().find(|(at, _)| *at as usize == i).map_or("a label of no note", |(_, s)| s.as_str());
        let past = done.checked_sub(1).map_or("none", said);
        return format!(", past the label \"{past}\" and not yet at \"{}\"", said(done));
    }
    // Both barrier commands end a stretch: the legacy one and `Barrier`.
    let barrier = |op: &D3D12_AUTO_BREADCRUMB_OP| {
        *op == D3D12_AUTO_BREADCRUMB_OP_RESOURCEBARRIER || *op == D3D12_AUTO_BREADCRUMB_OP_BARRIER
    };
    let from = history[..done].iter().rposition(barrier).map_or(0, |b| b + 1);
    let to = history[done..]
        .iter()
        .position(barrier)
        .map_or(history.len(), |b| (done + b).max(done + 1));
    let mut text = format!(", commands {from}..{to} between its barriers:");
    let mut shown = 0;
    // From just before the command the GPU had not finished: the first
    // twelve after the barrier named draws long done when a list of 79
    // mesh draws stopped at its 45th.
    for i in from.max(done.saturating_sub(4))..to {
        let op = history[i];
        if op == D3D12_AUTO_BREADCRUMB_OP_SETMARKER || shown == 12 {
            continue;
        }
        shown += 1;
        let marker = i
            .checked_sub(1)
            .filter(|&m| history[m] == D3D12_AUTO_BREADCRUMB_OP_SETMARKER)
            .and_then(|m| markers.iter().find(|(at, _)| *at as usize == m))
            .map_or("no marker", |(_, s)| s.as_str());
        text.push_str(&format!("; command {i} (op {}): {marker}", op.0));
    }
    // Every command of the stretch, and of the one before it (work two
    // stretches apart can overlap on the card too), by program.
    let before = history[..from.saturating_sub(1)].iter().rposition(barrier).map_or(0, |b| b + 1);
    let marker_of = |i: usize| {
        i.checked_sub(1)
            .filter(|&m| history[m] == D3D12_AUTO_BREADCRUMB_OP_SETMARKER)
            .and_then(|m| markers.iter().find(|(at, _)| *at as usize == m))
            .map(|(_, s)| s.as_str())
    };
    let mut programs: Vec<(String, u32, usize)> = Vec::new();
    let mut naming = Vec::new();
    for i in before..to {
        let op = history[i];
        if op == D3D12_AUTO_BREADCRUMB_OP_SETMARKER || barrier(&op) {
            continue;
        }
        let marker = marker_of(i);
        let name = marker.map_or_else(
            || "no marker".to_owned(),
            |m| match (m.find('['), m.find(']')) {
                (Some(a), Some(b)) if a < b => m[..=b].to_owned(),
                _ => m.chars().take(60).collect(),
            },
        );
        let name = format!("op {} {name}", op.0);
        match programs.iter_mut().find(|p| p.0 == name) {
            Some(p) => p.1 += 1,
            None => programs.push((name, 1, i)),
        }
        if let (Some(m), Some((start, len))) = (marker, copy) {
            // Addresses are written in hex with 0x, or in decimal (buffer views).
            let hit = hex_words(m).any(|a| a >= start && a < start + len);
            if hit {
                naming.push(i);
            }
        }
    }
    text.push_str(&format!("; all commands {before}..{to} by program (name, count, first command): {programs:?}"));
    if let Some((start, len)) = copy {
        text.push_str(&format!("; commands whose marker names an address in the copy {start:#x}+{len:#x}: {naming:?}"));
        for &i in naming.iter().take(3) {
            if i < from.max(done.saturating_sub(4)) {
                text.push_str(&format!("; command {i} (op {}): {}", history[i].0, marker_of(i).unwrap_or("no marker")));
            }
        }
    }
    text
}

/// The numbers in `text` that may be addresses: `0x` hex words, and decimal
/// words of 9 digits or more (a buffer view's address is written so).
fn hex_words(text: &str) -> impl Iterator<Item = u64> + '_ {
    text.split(|c: char| !c.is_ascii_alphanumeric()).filter_map(|w| {
        if let Some(h) = w.strip_prefix("0x") {
            u64::from_str_radix(h, 16).ok()
        } else if w.len() >= 9 {
            w.parse::<u64>().ok()
        } else {
            None
        }
    })
}

pub(crate) fn transition(
    resource: &ID3D12Resource,
    before: D3D12_RESOURCE_STATES,
    after: D3D12_RESOURCE_STATES,
) -> D3D12_RESOURCE_BARRIER {
    D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
        Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                // SAFETY: a borrowed pointer; the barrier never releases it.
                pResource: unsafe { std::mem::transmute_copy(resource) },
                Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                StateBefore: before,
                StateAfter: after,
            }),
        },
    }
}

