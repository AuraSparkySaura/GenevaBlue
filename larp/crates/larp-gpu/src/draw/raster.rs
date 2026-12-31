use super::*;

/// Fixed-function state, straight onto the host list.
pub(crate) fn viewports(list: &HostList, viewports: &[D3D12_VIEWPORT]) {
    // (geneva: a compute list takes no graphics state, `HostList::is_compute`.)
    if list.is_compute() {
        return;
    }
    // SAFETY: an open list.
    unsafe { list.raw().RSSetViewports(viewports) };
}

pub(crate) fn scissors(list: &HostList, rects: &[RECT]) {
    // (geneva: a compute list takes no graphics state, `HostList::is_compute`.)
    if list.is_compute() {
        return;
    }
    // SAFETY: an open list.
    unsafe { list.raw().RSSetScissorRects(rects) };
}

pub(crate) fn blend_factor(list: &HostList, factor: Option<&[f32; 4]>) {
    // (geneva: a compute list takes no graphics state, `HostList::is_compute`.)
    if list.is_compute() {
        return;
    }
    // SAFETY: an open list.
    unsafe { list.raw().OMSetBlendFactor(factor) };
}

pub(crate) fn stencil_ref(list: &HostList, reference: u32) {
    // (geneva: a compute list takes no graphics state, `HostList::is_compute`.)
    if list.is_compute() {
        return;
    }
    #[cfg(feature = "diagnostics")]
    crate::capture::op(std::ptr::from_ref(list) as usize, || format!("STENCIL REF {reference:#x}"));
    // SAFETY: an open list.
    unsafe { list.raw().OMSetStencilRef(reference) };
}

pub(crate) fn depth_bounds(list: &HostList, min: f32, max: f32) {
    // (geneva: a compute list takes no graphics state, `HostList::is_compute`.)
    if list.is_compute() {
        return;
    }
    #[cfg(feature = "diagnostics")]
    crate::capture::op(std::ptr::from_ref(list) as usize, || {
        format!("DEPTH BOUNDS {min}..{max}")
    });
    if crate::host::host().is_some_and(|h| h.depth_bounds())
        && let Ok(l1) = list.raw().cast::<ID3D12GraphicsCommandList1>()
    {
        // SAFETY: an open list on a device that supports depth bounds.
        unsafe { l1.OMSetDepthBounds(min, max) };
    }
}
