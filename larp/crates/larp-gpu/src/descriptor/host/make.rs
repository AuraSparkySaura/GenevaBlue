/// Makes the host descriptor for `view` at `at`: the host resource it
/// views, and for a raw buffer view the bytes by which it begins before
/// the title's view (`raw_window`; 0 for any other view), which the slot's
/// entry in its heap's table of shifts must say ([`HostHeap::set_shift`]);
/// or `None` if it cannot.
pub(super) fn make(view: &View, at: D3D12_CPU_DESCRIPTOR_HANDLE) -> Option<(Kept, u32)> {
    let host = host()?;
    let device = &host.device;
    match view {
        &View::Constant(address, size) => {
            let shadow = crate::shadow::find(address, u64::from(size))?;
            let gpu = shadow.gpu(address);
            if gpu % 256 != 0 {
                once!(
                    address = format_args!("{address:#x}"),
                    "constant view: not on 256 bytes on the host, not made"
                );
                return None;
            }
            let desc = D3D12_CONSTANT_BUFFER_VIEW_DESC {
                BufferLocation: gpu,
                SizeInBytes: constant_bytes(size),
            };
            // SAFETY: a slot of our heap; the range lies in the host copy.
            unsafe { device.CreateConstantBufferView(Some(&desc), at) };
            crate::shows::wrote(at, Some(&shadow.buffer), "as a constant view");
            Some((Some(shadow.buffer.clone()), 0))
        }
        View::Shader(resource, desc) => {
            let resource = *resource as crate::object::This;
            if let Some(copy) = crate::resource::host_copy(resource) {
                let texture = &copy.texture;
                // The title's views of textures with a stencil plane, as it
                // describes them (format, dimension, component mapping, a
                // pad, then first level, levels, plane): each distinct one
                // once. They say how its shaders read the stencil plane
                // (the lighting takes each pixel's material class and its
                // "inside a room" bit from it).
                #[cfg(feature = "diagnostics")]
                {
                    // SAFETY: a live resource.
                    let own = unsafe { texture.GetDesc() }.Format.0;
                    if matches!(own, 19..=22 | 44..=47) {
                        static SEEN: Mutex<Vec<(i32, Option<[u32; 10]>)>> = Mutex::new(Vec::new());
                        let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
                        if seen.len() < 64 && !seen.contains(&(own, *desc)) {
                            seen.push((own, *desc));
                            tracing::debug!(
                                ?resource,
                                texture_format = own,
                                view = ?desc,
                                "shader view: of a depth-stencil texture"
                            );
                        }
                    }
                }
                let mut desc = desc.as_ref().map(srv_desc);
                if !fits(texture, desc.as_mut().map(|d| &mut d.Format), false, copy.casts()) {
                    return None;
                }
                if let Some(d) = &desc
                    && !in_texture(texture, &view_words(d), 4, false)
                {
                    return None;
                }
                // SAFETY: a live texture and a slot of our heap.
                unsafe {
                    device.CreateShaderResourceView(
                        texture,
                        desc.as_ref().map(std::ptr::from_ref),
                        at,
                    )
                };
                crate::shows::wrote(at, Some(texture), "as a shader view of an object");
                Some((Some(texture.clone()), 0))
            } else if let (Some((data, len)), Some(desc)) =
                (crate::resource::buffer_bytes(resource), desc)
            {
                buffer_srv(data as u64, len, srv_desc(desc), at)
            } else {
                None
            }
        }
        View::Unordered(resource, _counter, desc) => {
            let resource = *resource as crate::object::This;
            let Some(texture) = crate::resource::host_resource(resource) else {
                return match (crate::resource::buffer_bytes(resource), desc) {
                    (Some((data, len)), Some(desc)) => {
                        buffer_uav(data as u64, len, uav_desc(desc), at)
                    }
                    _ => None,
                };
            };
            // The first such views of depth textures are logged as the
            // title describes them (format, dimension, then mip, slices and
            // plane): they say which planes shaders write, and as what.
            if crate::resource::depth_and_unordered(resource) {
                static LOGGED: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
                if LOGGED.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 512 {
                    tracing::debug!(
                        ?resource,
                        view = ?desc,
                        "unordered texture view: of a depth texture"
                    );
                }
            }
            let mut desc = desc.as_ref().map(uav_desc);
            // A depth texture's unordered access is its colour twin's: the
            // host gives a depth texture none.
            let twin = crate::resource::twin_resource(resource)
                .and_then(|twin| Some((twin, twin_uav(twin, desc.as_ref())?)))
                // A view of the depth plane of a texture with a stencil
                // plane: of that plane's own twin.
                .or_else(|| {
                    let twin = crate::resource::twin_plane_resource(resource)?;
                    Some((twin, twin_uav(twin, desc.as_ref())?))
                });
            let texture = match twin {
                Some((twin, view)) => {
                    desc = Some(view);
                    twin
                }
                None => texture,
            };
            if !fits(texture, desc.as_mut().map(|d| &mut d.Format), true, &[]) {
                return None;
            }
            if let Some(d) = &desc
                && !in_texture(texture, &view_words(d), 2, true)
            {
                return None;
            }
            // SAFETY: a live texture and a slot of our heap.
            unsafe {
                device.CreateUnorderedAccessView(
                    texture,
                    None::<&ID3D12Resource>,
                    desc.as_ref().map(std::ptr::from_ref),
                    at,
                )
            };
            crate::shows::wrote(at, Some(texture), "as an unordered view of an object");
            Some((Some(texture.clone()), 0))
        }
        View::Sampler(words) => {
            // SAFETY: 13 words in the host's layout.
            let desc = unsafe {
                std::ptr::from_ref(words)
                    .cast::<D3D12_SAMPLER_DESC>()
                    .read_unaligned()
            };
            // SAFETY: a slot of our sampler heap.
            unsafe { device.CreateSampler(&desc, at) };
            Some((None, 0))
        }
        View::ConsoleSampler(words) => {
            let desc = crate::sampler::console(words);
            // SAFETY: a slot of our sampler heap.
            unsafe { device.CreateSampler(&desc, at) };
            Some((None, 0))
        }
        View::Placed(unordered, resource, desc) => {
            if crate::texevents::takes(view) {
                return make_event(view, at).map(|(kept, _)| (kept, 0));
            }
            if let Some(view) = placed_texture_with(view, true) {
                let made = make(&view, at);
                #[cfg(feature = "diagnostics")]
                if made.is_none()
                    && let View::Shader(r, _) = view
                {
                    crate::nullviews::made(if crate::resource::host_resource(r as crate::object::This).is_none() {
                        crate::nullviews::OLD_NO_HOST
                    } else {
                        crate::nullviews::OLD_REFUSED
                    });
                }
                return made;
            }
            const BUFFER: u32 = 1;
            #[cfg(feature = "diagnostics")]
            if !*unordered && resource[0] != BUFFER {
                crate::nullviews::made(crate::nullviews::OLD_NO_RESOURCE);
            }
            if resource[0] != BUFFER {
                // shortcut: unordered access to a texture the title placed
                // itself is not mirrored; give it a resource as shader
                // views of such textures get when a dispatch writes one.
                once!(dimension = resource[0], "unordered texture view: of a texture the title placed, not mirrored, not made");
                return None;
            }
            // The resource description's width, after the alignment, cut
            // to the buffer it pads ([`buffer_extent`]).
            let (address, len) = buffer_extent(view)?;
            let words: &[u32; 10] = desc[..10].try_into().unwrap_or(&[0; 10]);
            if *unordered {
                buffer_uav(address, len, uav_desc(words), at)
            } else {
                buffer_srv(address, len, srv_desc(words), at)
            }
        }
    }
}

/// The host view of a placed texture of `crate::texevents`: of its entry's
/// texture, with the view's levels moved to those it holds; with the entry's
/// texture. `None` (a null view): no entry of the view's description at its
/// address, or a view the host refuses.
fn make_event(
    view: &View,
    at: D3D12_CPU_DESCRIPTOR_HANDLE,
) -> Option<(Kept, std::sync::Arc<crate::texevents::Hosted>)> {
    make_event_found(at, crate::texevents::lookup(view))
}

/// [`make_event`] of what the registry had for the view when it was read
/// (`crate::texevents` `lookup`; a title slot's making: what
/// `crate::texevents::hold` judged).
fn make_event_found(
    at: D3D12_CPU_DESCRIPTOR_HANDLE,
    found: Result<(std::sync::Arc<crate::texevents::Hosted>, [u32; 10]), crate::texevents::Miss>,
) -> Option<(Kept, std::sync::Arc<crate::texevents::Hosted>)> {
    let host = host()?;
    let (hosted, words) = match found {
        Ok(found) => found,
        Err(_miss) => {
            #[cfg(feature = "diagnostics")]
            crate::nullviews::made(match _miss {
                crate::texevents::Miss::NoEntry => crate::nullviews::NO_ENTRY,
                crate::texevents::Miss::Other => crate::nullviews::OTHER_DESC,
                crate::texevents::Miss::NoMemory => crate::nullviews::NO_MEMORY,
                crate::texevents::Miss::Creation => crate::nullviews::CREATION,
            });
            return None;
        }
    };
    // (Made here if neither the texture thread nor a drain needed it yet;
    // none: the host had no memory for it.)
    let Some(texture) = hosted.texture(crate::texevents::Maker::Slot) else {
        #[cfg(feature = "diagnostics")]
        crate::nullviews::made(crate::nullviews::REFUSED);
        return None;
    };
    let mut desc = srv_desc(&words);
    if !fits(texture, Some(&mut desc.Format), false, &[]) || !in_texture(texture, &view_words(&desc), 4, false) {
        #[cfg(feature = "diagnostics")]
        crate::nullviews::made(crate::nullviews::REFUSED);
        return None;
    }
    #[cfg(feature = "diagnostics")]
    crate::nullviews::made(if hosted.ready() { 0 } else { crate::nullviews::NOT_FILLED });
    // SAFETY: a live texture and a slot of our heap.
    unsafe { host.device.CreateShaderResourceView(texture, Some(&desc), at) };
    crate::shows::wrote(at, Some(texture), "as a view of a placed texture");
    Some((Some(texture.clone()), hosted))
}

/// A shader view of a texture the title placed in memory itself, as a view
/// of the resource made for that memory (on first use); one in another
/// format, of the memory of a texture the host writes, that the pair table
/// casts (`crate::formatviews`), as a view of that texture.
pub(crate) fn placed_texture(view: &View) -> Option<View> {
    placed_texture_with(view, false)
}

/// [`placed_texture`]; `making`: for the making of a slot, counted.
fn placed_texture_with(view: &View, making: bool) -> Option<View> {
    const BUFFER: u32 = 1;
    use crate::formatviews::{N, add};
    let View::Placed(false, resource, desc) = view else {
        return None;
    };
    // The registry's views lie where no texture the host writes does
    // (`crate::texevents::takes`): none of them is a cast view.
    if resource[0] == BUFFER || crate::texevents::takes(view) {
        return None;
    }
    let address = u64::from(desc[10]) | u64::from(desc[11]) << 32;
    let words: Option<[u32; 10]> = desc[..10].try_into().ok();
    // The view's format, or the description's if it names none.
    let format = if desc[0] != 0 { desc[0] } else { resource[8] };
    match crate::resource::cast_at(address, resource, format) {
        Some(Ok((written, copy))) => {
            if making {
                add(N::Views, 1);
                copy.note_cast_view();
            }
            return Some(View::Shader(written as usize, words));
        }
        Some(Err(why)) if making => add(
            match why {
                crate::resource::Left::Shape => N::LeftShape,
                crate::resource::Left::NotCastable => N::LeftNotCastable,
            },
            1,
        ),
        _ => {}
    }
    let texture = crate::resource::texture_at(address, resource)?;
    Some(View::Shader(texture as usize, words))
}

/// What a use of a texture view finds the view to be (`crate::draw`'s
/// `readable`): the view a placed one stands for, and that view's texture on
/// the host. A staged view of a texture keeps it from its making
/// (`super::stage`'s `Kept`), and a use of it does only what belongs to the
/// list. It is a property of the view while the staged view answers:
/// - a placed view's answer, a cast, an alias and whether the title's
///   events take the view are found by what lies at the view's address (a
///   texture the host writes, a texture object), and each change there is
///   told (`crate::resource`'s `object_changed`), which makes the staged
///   views of that address again (`super::stage::changed`);
/// - a host copy is made once, with its twin, before the staged view's own
///   host view is made of it, and is kept until the title releases the
///   texture, which ends the views of it (`super::stage::forgot`; the
///   textures made for placed views are kept for the run).
pub(crate) struct TextureUse {
    /// A view the title placed, as a view of the texture made for its
    /// memory or cast over it ([`placed_texture`]); none for any other view.
    pub(crate) placed: Option<View>,
    /// The host side of the view (as placed).
    pub(crate) side: TextureSide,
}

/// A texture view's host side, as a use asks for it ([`TextureUse`]).
#[derive(Default)]
pub(crate) struct TextureSide {
    /// A view the title placed in another format that is a view of the
    /// texture the host writes there (`crate::formatviews`).
    pub(crate) cast: bool,
    /// The texture's host copy.
    pub(crate) copy: Option<std::sync::Arc<crate::resource::HostTexture>>,
    /// Of an unordered view of a depth texture: its colour twin, which the
    /// writes go to (`crate::resource::Twin`).
    pub(crate) twin: Option<std::sync::Arc<crate::resource::Twin>>,
    /// Of a shader view of a texture made for a placed view: the texture the
    /// host writes in the same memory, whose texels it shows
    /// (`crate::resource::alias_of`).
    pub(crate) alias: Option<usize>,
}

impl TextureSide {
    /// Of `view`, a view as [`placed_texture`] leaves it (`placed`: one it
    /// gave), found as a use finds it: the host copy is made if it is not
    /// yet. Empty for a view of neither kind.
    pub(crate) fn of(view: &View, placed: bool) -> Self {
        match view {
            View::Shader(resource, _) => {
                let this = *resource as crate::object::This;
                TextureSide {
                    cast: placed && !crate::resource::made_for_views(this),
                    copy: crate::resource::host_side(this).map(|(copy, _)| copy),
                    twin: None,
                    alias: crate::resource::alias_of(this).map(|source| source as usize),
                }
            }
            View::Unordered(resource, ..) => match crate::resource::host_side(*resource as crate::object::This) {
                Some((copy, twin)) => TextureSide { copy: Some(copy), twin, ..TextureSide::default() },
                None => TextureSide::default(),
            },
            _ => TextureSide::default(),
        }
    }

    /// Whether `other` is the same host side.
    #[cfg(feature = "diagnostics")]
    fn same(&self, other: &TextureSide) -> bool {
        fn same<T>(a: &Option<std::sync::Arc<T>>, b: &Option<std::sync::Arc<T>>) -> bool {
            match (a, b) {
                (Some(a), Some(b)) => std::sync::Arc::ptr_eq(a, b),
                (None, None) => true,
                _ => false,
            }
        }
        self.cast == other.cast
            && same(&self.copy, &other.copy)
            && same(&self.twin, &other.twin)
            && self.alias == other.alias
    }
}

/// What a use of `view` finds it to be ([`TextureUse`]), asked as a use asks,
/// if it is a view of a texture: a shader or unordered view of one, or a
/// view the title placed in a texture's memory. None for a view of a buffer
/// and of nothing.
pub(crate) fn texture_use(view: &View) -> Option<TextureUse> {
    const BUFFER: u32 = 1;
    let placed = placed_texture(view);
    let shown = placed.as_ref().unwrap_or(view);
    let texture = match shown {
        View::Shader(r, _) | View::Unordered(r, ..) => {
            *r != 0 && crate::resource::buffer_bytes(*r as crate::object::This).is_none()
        }
        View::Placed(false, resource, _) => resource[0] != BUFFER,
        _ => false,
    };
    if !texture {
        return None;
    }
    let side = TextureSide::of(shown, placed.is_some());
    Some(TextureUse { placed, side })
}

/// Diagnostics builds: at every use of a
/// staged view's kept [`TextureUse`], it is compared with the one a use
/// finds now ([`texture_use`]); differences counted (`drawstat`), the first
/// few said. What a use finds now is asked as a use asks: the host copy of
/// a texture the kept one does not name is made if it is not yet, as the
/// use would have made it without the kept one.
#[cfg(feature = "diagnostics")]
pub(crate) mod texture_check {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

    use super::{TextureUse, View, drawstat};

    /// `kept`, a staged view's of `view`, against what a use finds now.
    pub(crate) fn compare(view: &View, kept: &TextureUse) {
        drawstat::add(drawstat::TEXTURE_CHECK_COMPARED, 1);
        let fresh = super::texture_use(view);
        if fresh.as_ref().is_some_and(|f| f.placed == kept.placed && f.side.same(&kept.side)) {
            return;
        }
        drawstat::add(drawstat::TEXTURE_CHECK_DIFFERENT, 1);
        static SAID: AtomicU64 = AtomicU64::new(0);
        if SAID.fetch_add(1, Relaxed) < 16 {
            let describe = |t: Option<&TextureUse>| match t {
                Some(t) => format!(
                    "placed {:?}, cast {}, copy {:?}, twin {}, alias {:x?}",
                    t.placed,
                    t.side.cast,
                    t.side.copy.as_ref().map(std::sync::Arc::as_ptr),
                    t.side.twin.is_some(),
                    t.side.alias,
                ),
                None => "no texture".into(),
            };
            tracing::warn!(
                ?view,
                "bind path check: a staged view kept another texture than a use finds now: kept {}, found {} \
                 (the first 16 are said)",
                describe(Some(kept)),
                describe(fresh.as_ref()),
            );
        }
    }
}
