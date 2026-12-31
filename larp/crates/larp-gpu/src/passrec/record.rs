use super::*;

/// Before an execution of `p` on `list` (`what`: the command and its
/// counts as recorded), with the views its tables name (`views`), its
/// render targets and its depth target (and whether it writes it). Records
/// what it reads; [`after`] what it wrote.
pub(crate) fn before(
    list: &HostList,
    p: &HostPipeline,
    what: impl FnOnce() -> String,
    views: impl FnOnce() -> Vec<Named>,
    targets: &[usize],
    depth: Option<(usize, bool)>,
) -> Option<Token> {
    let c = config()?;
    let (entry, textures) = watched(p)?;
    add(at::WATCHED, 1);
    let record_frame = crate::queue::presented() + 1;
    let full = {
        let mut firsts = lock(&FIRSTS);
        if firsts.len() < c.watch.len() {
            firsts.resize(c.watch.len(), (0, 0));
        }
        let f = &mut firsts[entry];
        // A thread still recording for the frame before counts into this one.
        if f.0 < record_frame {
            *f = (record_frame, 0);
        }
        f.1 += 1;
        f.1 <= c.first
    };
    let id = NEXT.fetch_add(1, Relaxed);
    let list_id = list.id();
    let program = p.stages.iter().map(|s| format!("{}:{}", s.shader.stage, s.shader.hash)).collect::<Vec<_>>().join(",");
    let toggle = TOGGLE.load(Relaxed);
    let mut exec = Exec {
        id,
        program,
        what: what(),
        list: list_id,
        pos: 0,
        record_frame,
        toggle,
        submission: 0,
        in_submission: 0,
        frame: 0,
        full,
        copies: Vec::new(),
        consts: Vec::new(),
    };
    let mut outputs = Vec::new();
    if full {
        add(at::FULL, 1);
        let named = views();
        let mut waited = false;
        let mut seen: Vec<(u64, u32)> = Vec::new();
        for n in &named {
            if let View::Constant(address, size) = n.view
                && !seen.contains(&(address, size))
            {
                seen.push((address, size));
                let place = format!("{} t{}+{} cbv", n.stage, n.slot, n.entry);
                constants(list, c, &mut exec, place, address, size, &mut waited);
            }
        }
        if waited {
            // The copies' reads done before the execution may write the bytes.
            crate::barriers::wait(list, crate::barriers::Wait::CopyAfter);
        }
        if textures {
            let mut inputs: Vec<(Arc<crate::resource::HostTexture>, String, usize)> = Vec::new();
            let named_twice = |list: &[(Arc<crate::resource::HostTexture>, String, usize)], tex: &Arc<crate::resource::HostTexture>| {
                list.iter().any(|t| Arc::ptr_eq(&t.0, tex))
            };
            for n in &named {
                let Some((resource, uav)) = texture_of(&n.view) else { continue };
                let Some(tex) = host_texture(resource, uav) else { continue };
                let place = format!("{} t{}+{} {}", n.stage, n.slot, n.entry, if uav { "uav" } else { "srv" });
                if !named_twice(&inputs, &tex) {
                    inputs.push((tex.clone(), place.clone(), resource));
                }
                if uav && !named_twice(&outputs, &tex) {
                    outputs.push((tex, place, resource));
                }
            }
            for (i, &t) in targets.iter().enumerate().filter(|(_, t)| **t != 0) {
                if let Some(tex) = crate::resource::host_copy_made(t as This) {
                    outputs.push((tex, format!("target {i}"), t));
                }
            }
            if let Some((d, written)) = depth.filter(|d| d.0 != 0)
                && let Some(tex) = crate::resource::host_copy_made(d as This)
            {
                if written {
                    outputs.push((tex, "depth".to_owned(), d));
                } else {
                    inputs.push((tex, "depth (tested)".to_owned(), d));
                }
            }
            for (tex, place, resource) in inputs {
                let copy = texture(list, c, &tex, "in", place, resource, id, record_frame);
                exec.copies.push(copy);
            }
        }
    } else {
        add(at::COUNTED, 1);
    }
    let mut pending = lock(&PENDING);
    let execs = pending.get_or_insert_with(HashMap::new).entry(list_id).or_default();
    exec.pos = execs.len() as u32;
    execs.push(exec);
    drop(pending);
    Some(Token { list: list_id, id, record_frame, outputs })
}

/// The title's clear of `resource` on `list` (`what`: its value and
/// rectangles), a line among the list's recorded executions with no copy
/// and no constants. A texture a watched execution reads may have been
/// written by none of them: a clear between two of them is the write the
/// copies cannot show, and its line places it.
pub(crate) fn clear(list: &HostList, resource: usize, what: impl FnOnce() -> String) {
    if config().is_none() {
        return;
    }
    let list_id = list.id();
    let mut exec = Exec {
        id: NEXT.fetch_add(1, Relaxed),
        program: format!("clear:{resource:#x}"),
        what: what(),
        list: list_id,
        pos: 0,
        record_frame: crate::queue::presented() + 1,
        toggle: TOGGLE.load(Relaxed),
        submission: 0,
        in_submission: 0,
        frame: 0,
        full: true,
        copies: Vec::new(),
        consts: Vec::new(),
    };
    let mut pending = lock(&PENDING);
    let execs = pending.get_or_insert_with(HashMap::new).entry(list_id).or_default();
    exec.pos = execs.len() as u32;
    execs.push(exec);
}

/// After the execution [`before`] gave `token` for: copies of what it wrote.
pub(crate) fn after(list: &HostList, token: Option<Token>) {
    let Some(token) = token else { return };
    let Some(c) = config() else { return };
    if token.outputs.is_empty() {
        return;
    }
    let copies: Vec<TexCopy> = token
        .outputs
        .iter()
        .map(|(tex, place, resource)| texture(list, c, tex, "out", place.clone(), *resource, token.id, token.record_frame))
        .collect();
    let mut pending = lock(&PENDING);
    if let Some(e) = pending.as_mut().and_then(|p| p.get_mut(&token.list)).and_then(|v| v.iter_mut().rev().find(|e| e.id == token.id)) {
        e.copies.extend(copies);
    }
}

pub(super) fn file_word(place: &str) -> String {
    place.chars().map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '-' }).collect()
}

/// Block-compressed formats (4x4 texel blocks).
pub(super) fn compressed(format: u32) -> bool {
    matches!(format, 70..=84 | 94..=99)
}

/// The box of a texture `w` x `h` the crop takes: x, y, w, h.
pub(super) fn crop_box(c: &Config, w: u32, h: u32, block: bool, depth_stencil: bool) -> [u32; 4] {
    let Some(f) = c.crop else { return [0, 0, w, h] };
    if depth_stencil || w < CROP_MIN || h < CROP_MIN {
        return [0, 0, w, h];
    }
    let mut x = ((f[0] * w as f32) as u32).min(w - 1);
    let mut y = ((f[1] * h as f32) as u32).min(h - 1);
    let mut bw = ((f[2] * w as f32).ceil() as u32).clamp(1, w - x);
    let mut bh = ((f[3] * h as f32).ceil() as u32).clamp(1, h - y);
    if block {
        x &= !3;
        y &= !3;
        bw = bw.next_multiple_of(4).min(w - x);
        bh = bh.next_multiple_of(4).min(h - y);
    }
    [x, y, bw, bh]
}
