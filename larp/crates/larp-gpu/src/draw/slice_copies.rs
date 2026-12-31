use super::*;
use crate::descriptor::View;
use crate::host::SliceCopy;
use crate::slices::{DEPTH_COPY, NOT, Shown, pairs, plain};

impl State {
    /// geneva (`crate::slices`): the title's dispatch of its copy program `p` as copies of slices, if the texture it
    /// writes holds everything itself and it copies whole slices as they are.
    pub(super) fn slice_copy(&self, p: &HostPipeline, groups: [u32; 3]) -> Option<SliceCopy> {
        let [stage] = &p.stages[..] else { return None };
        if stage.shader.hash != DEPTH_COPY {
            return None;
        }
        let made = self.slice_copy_of(groups);
        static TOLD: [std::sync::Once; 2] = [const { std::sync::Once::new() }; 2];
        TOLD[usize::from(made.is_ok())].call_once(|| match &made {
            Ok(copy) => {
                // SAFETY: two live textures.
                let [from, to] = [&copy.source, &copy.depth].map(|t| unsafe { t.texture.GetDesc() });
                tracing::info!(
                    ?groups,
                    pairs = ?copy.pairs,
                    from = format_args!("{}x{}x{} f{}", from.Width, from.Height, from.DepthOrArraySize, from.Format.0),
                    to = format_args!("{}x{}x{} f{}", to.Width, to.Height, to.DepthOrArraySize, to.Format.0),
                    "slice copies: the title's copy of a depth texture's slices is made as such (said once)"
                );
            }
            Err(why) => tracing::info!(?groups, "slice copies: the title's copy goes out as its program: {why} (said once)"),
        });
        if made.is_err() {
            crate::slices::add(NOT, 1);
        }
        made.ok()
    }

    /// geneva (28 Dec 2026, [`crate::slices::spared`]): the depth texture that the title's program `p` enlarges the picture's
    /// depth into, if it is that program and writes nothing else.
    pub(super) fn enlarged(&self, p: &HostPipeline) -> Option<std::sync::Arc<crate::resource::HostTexture>> {
        let [stage] = &p.stages[..] else { return None };
        if stage.shader.hash != crate::slices::DEPTH_ENLARGED || !crate::slices::spared() {
            return None;
        }
        let t = stage.translated();
        let mut written = t.used.iter().filter(|u| u.kind == ResourceType::Uav);
        let (Some(u), None) = (written.next(), written.next()) else { return None };
        if u.root != RootType::Table || t.writes_memory() || t.writes_picked() {
            return None;
        }
        let Some(&Root::Table(table)) = self.compute.get(usize::from(u.slot)) else { return None };
        let Some(View::Unordered(object, _, _)) = crate::descriptor::view(table + u64::from(u.table_offset_dwords) * 4) else {
            return None;
        };
        let (depth, twin) = crate::resource::host_side(object as This)?;
        twin.is_some().then_some(depth)
    }

    /// [`State::slice_copy`], or why it is none.
    fn slice_copy_of(&self, groups: [u32; 3]) -> Result<SliceCopy, String> {
        // (Its table: what it reads, 8 dwords; what it writes, 8; its numbers.)
        let Some(&Root::Table(table)) = self.compute.first() else { return Err("no table".into()) };
        let view = |dword: u64| crate::descriptor::view(table + 4 * dword);
        let (Some(View::Shader(from, read)), Some(View::Unordered(to, _, written)), Some(View::Constant(numbers, size))) =
            (view(0), view(8), view(16))
        else {
            return Err(format!("its views are {:?}, {:?} and {:?}", view(0), view(8), view(16)));
        };
        let mut bytes = [0u8; 16];
        if size < 16
            || !crate::texture::committed(numbers as *const u8, 16)
            || !crate::host::read_into(numbers as *const u8, &mut bytes)
        {
            return Err(format!("its numbers are not to be read ({size} bytes at {numbers:#x})"));
        }
        let word = |i: usize| u32::from_le_bytes([bytes[4 * i], bytes[4 * i + 1], bytes[4 * i + 2], bytes[4 * i + 3]]);
        let side = |r: usize| crate::resource::host_side(r as This);
        let (Some((source, _)), Some((depth, Some(twin)))) = (side(from), side(to)) else {
            return Err("a texture has no host copy, or no twin".into());
        };
        // (One whose barriers are the layer's rests where shaders read it, not where copies may.)
        if source.rest().is_some() || depth.rest().is_some() {
            return Err("a texture is one of the layer's own".into());
        }
        if !crate::slices::alone(&depth, &twin) {
            return Err("what it writes is one slice alone and no lamp's, or has a stencil plane".into());
        }
        // A view's words (`descriptor::host::in_texture`): format, dimension; then level, levels, first slice, slices
        // of a shader view, or level, first slice, slices of an unordered one.
        let shown = |copy: &crate::resource::HostTexture, words: Option<[u32; 10]>, unordered: bool| {
            // SAFETY: a live texture.
            let d = unsafe { copy.texture.GetDesc() };
            let [levels, slices, _] = copy.shape();
            let (format, level, first) = match words {
                None => (0, 0, 0),
                Some(w) if w[1] == 5 && unordered => (w[0], w[2], w[3]),
                Some(w) if w[1] == 4 && unordered => (w[0], w[2], 0),
                Some(w) if w[1] == 5 => (w[0], w[4], w[6]),
                Some(w) if w[1] == 4 => (w[0], w[4], 0),
                Some(_) => return None,
            };
            let size = [d.Width as u32, d.Height].map(|s| s.checked_shr(level).unwrap_or(0).max(1));
            Some(Shown { size, levels, slices, level, first, plain: plain(d.Format.0 as u32, format) })
        };
        let (Some(a), Some(b)) = (shown(&source, read, false), shown(&depth, written, true)) else {
            return Err(format!("views of another dimension: {read:?} {written:?}"));
        };
        let scale = [f32::from_bits(word(0)), f32::from_bits(word(1))];
        let begins = [word(2), word(3)];
        let Some(pairs) = pairs(a, b, scale, begins, groups) else {
            return Err(format!("not whole slices as they are: {a:?} into {b:?}, scale {scale:?}, from slices {begins:?}"));
        };
        // (Of one texture into itself: never a slice it reads.)
        if std::sync::Arc::ptr_eq(&source, &depth) && pairs.iter().any(|(_, to)| pairs.iter().any(|(from, _)| from == to)) {
            return Err(format!("slices of one texture onto each other: {pairs:?}"));
        }
        Ok(SliceCopy { source, depth, pairs })
    }
}
