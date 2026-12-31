//! geneva (Intel port, 2026-12-06, after the Darner layer's `mesh_rest`): a mesh pipeline is bound
//! on an Intel card only for its own draw. The Darner layer's authors saw an Arc B580 hang
//! (`DXGI_ERROR_DEVICE_HUNG`, now and then a page fault at a small address) on the first big
//! frame of the world whenever a mesh pipeline stayed bound while copies, clears, dispatches or
//! barriers were recorded after it. An early run on an Arc 140T: the device hung on the
//! first frame with the world (246 draws), with mesh pipelines in use. On the Arc 140T under the
//! Darner layer, binding a plain pipeline after the mesh draws moved the hang from 5 s to 14 to
//! 260 frames, and binding the mesh pipeline right before its draw and the plain one right after
//! it ("tight") to 59 and 429.
//!
//! Here, always tight: `crate::draw` binds a mesh pipeline right before each mesh draw (direct
//! or indirect) and the rest pipeline ([`after`]) right after it, so nothing else is ever
//! recorded with a mesh pipeline bound. The graphics root signature and its arguments stay (a
//! pipeline need match it only at a draw, and none is made with the rest pipeline).
//!
//! `mesh_rest`: `off` (never), `tight` (right after each draw), `late` (below); default: `tight` on
//! an Intel card only.
//!
//! `late` (23 Dec 2026): the rest pipeline goes in right before the next command that is not a mesh draw
//! (`HostList::list`), and the mesh pipeline stays for a next mesh draw of the same program (another one: the
//! rest pipeline between, `HostList::for_mesh`). Nothing else is recorded behind a mesh pipeline either way. Why: the Arc 140T empties its mesh stage whenever its mesh program is set, the
//! same one again included; no wait is in the driver's commands, the card does it. Measured on the card alone
//! (1,024 draws of one group, depth only, microseconds a draw; driver 32.0.101.9261):
//!
//! | the mesh program runs for | same program, nothing between | rest pipeline between, or another program |
//! |---|---|---|
//! | 64 rounds of a loop | 0.17 | 1.25 |
//! | 1,024 rounds | 2.03 | 16.2 to 16.5 |
//!
//! The same work from vertex programs costs 1.3 to 1.8 however they alternate. The trial flags `mesh_late` and
//! `mesh_tight` (`crate::trial`) turn it on and off for their turns.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::ID3DBlob;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
use windows::core::s;

/// Rest pipelines bound since the start.
pub(crate) static RESTS: AtomicU64 = AtomicU64::new(0);

/// Whether mesh pipelines are bound for their own draws alone (and the rest pipeline was made).
pub(crate) fn tight() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = match larp_core::config::active().mesh_rest.as_deref() {
            Some("off" | "0") => false,
            Some("tight" | "late" | "on" | "1") => true,
            _ => crate::host::host().is_some_and(|h| intel(&h.device)),
        };
        let on = on && rest().is_some();
        tracing::info!(on, "mesh pipelines bound for their own draws alone (mesh_rest; default on an Intel card)");
        on
    })
}

/// Whether the rest pipeline waits for the next command that is not a mesh draw, in a list opened now.
pub(crate) fn late() -> bool {
    static ALWAYS: OnceLock<bool> = OnceLock::new();
    let always = *ALWAYS.get_or_init(|| larp_core::config::active().mesh_rest.as_deref() == Some("late"));
    (always && !crate::trial::flag("mesh_tight")) || crate::trial::flag("mesh_late")
}

/// geneva (Intel port, 2026-12-10): whether every mesh draw, direct or indirect, is dropped
/// (`mesh_drop=1`; off when not set): the test of whether the device's removals on the Arc
/// 140T need mesh work at all (the Darner layer with its mesh draws skipped ran about 6,100 world
/// frames without one). The title's characters and most geometry are then not drawn.
pub(crate) fn dropped() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = larp_core::config::active().mesh_drop.unwrap_or(false);
        tracing::info!(on, "every mesh draw dropped (mesh_drop; off when not set)");
        on
    })
}

/// Whether `device` is an Intel card's.
pub(crate) fn intel(device: &ID3D12Device) -> bool {
    use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory2, DXGI_CREATE_FACTORY_FLAGS, IDXGIAdapter1, IDXGIFactory4};
    // SAFETY: plain queries.
    unsafe {
        CreateDXGIFactory2::<IDXGIFactory4>(DXGI_CREATE_FACTORY_FLAGS(0))
            .and_then(|f| f.EnumAdapterByLuid::<IDXGIAdapter1>(device.GetAdapterLuid()))
            .and_then(|a| a.GetDesc1())
            .is_ok_and(|d| d.VendorId == 0x8086)
    }
}

/// A vertex shader alone, with an empty root signature; its one point is outside the clip volume.
const SOURCE: &str = r#"
[RootSignature("")]
float4 vs(uint id : SV_VertexID) : SV_Position { return float4(2, 2, 2, 1); }
"#;

/// The rest pipeline (and the root signature it was made with, kept alive beside it).
pub(crate) struct Rest {
    _root: ID3D12RootSignature,
    pso: ID3D12PipelineState,
}
// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Rest {}
// SAFETY: as above.
unsafe impl Sync for Rest {}

/// The rest pipeline, made on first use; `None` if it cannot be made (logged once).
pub(crate) fn rest() -> Option<&'static Rest> {
    static REST: OnceLock<Option<Rest>> = OnceLock::new();
    REST.get_or_init(|| {
        let made = crate::host::host().ok_or_else(windows::core::Error::empty).and_then(|h| make(&h.device));
        match made {
            Ok(rest) => Some(rest),
            Err(e) => {
                tracing::warn!(error = %e, "no rest pipeline: mesh pipelines stay bound behind their draws");
                None
            }
        }
    })
    .as_ref()
}

fn make(device: &ID3D12Device) -> windows::core::Result<Rest> {
    let mut code: Option<ID3DBlob> = None;
    // SAFETY: the source and names live through the calls; the blob's bytes live while it does.
    unsafe {
        D3DCompile(SOURCE.as_ptr().cast(), SOURCE.len(), s!("mesh_rest"), None, None, s!("vs"), s!("vs_5_1"), 0, 0, &mut code, None)?;
        let vs = code.ok_or_else(windows::core::Error::empty)?;
        let bytes = std::slice::from_raw_parts(vs.GetBufferPointer().cast::<u8>(), vs.GetBufferSize());
        let root: ID3D12RootSignature = device.CreateRootSignature(0, bytes)?;
        let desc = D3D12_GRAPHICS_PIPELINE_STATE_DESC {
            pRootSignature: std::mem::transmute_copy(&root),
            VS: D3D12_SHADER_BYTECODE { pShaderBytecode: vs.GetBufferPointer(), BytecodeLength: vs.GetBufferSize() },
            SampleMask: u32::MAX,
            RasterizerState: D3D12_RASTERIZER_DESC {
                FillMode: D3D12_FILL_MODE_SOLID,
                CullMode: D3D12_CULL_MODE_NONE,
                DepthClipEnable: true.into(),
                ..Default::default()
            },
            PrimitiveTopologyType: D3D12_PRIMITIVE_TOPOLOGY_TYPE_POINT,
            NumRenderTargets: 0,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            ..Default::default()
        };
        let pso = device.CreateGraphicsPipelineState(&desc)?;
        Ok(Rest { _root: root, pso })
    }
}

/// The rest pipeline alone into `list`, in the place of the mesh pipeline whose draw was just
/// recorded. The caller forgets which pipeline the list has.
pub(crate) fn after(list: &ID3D12GraphicsCommandList) {
    let Some(rest) = rest() else { return };
    // SAFETY: an open list and a live pipeline.
    unsafe { list.SetPipelineState(&rest.pso) };
    RESTS.fetch_add(1, Ordering::Relaxed);
}
