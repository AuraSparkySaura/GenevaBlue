//! Test-only forwarding command list for the synthetic fog scene.
//! Missing methods are compile errors. No fallback can bypass recording.
#![allow(non_snake_case)]

use super::*;
use std::cell::RefCell;

thread_local! {
    static TRACE: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

fn note(line: impl Into<String>) {
    TRACE.with_borrow_mut(|lines| lines.push(line.into()));
}

pub(super) fn finish() {
    let lines = TRACE.take();
    let text = lines.join("\n") + "\n";
    if let Some(dir) = larp_core::config::active().fog_test_out.clone().map(std::path::PathBuf::into_os_string) {
        std::fs::write(std::path::Path::new(&dir).join("commands.tsv"), &text).unwrap();
    }
    assert_eq!(lines.len(), 64 * 12);
    for (i, pass) in lines.chunks_exact(12).enumerate() {
        let expected = [
            "ResourceBarrier\t0:64>8:4294967295\t0:UAV",
            "SetDescriptorHeaps\tviews",
            "SetComputeRootSignature\tfog",
            "SetComputeRoot32BitConstants\t0\t20\t0",
            &format!("SetComputeRootDescriptorTable\t1\t{}", 3 * i),
            "SetComputeRootUnorderedAccessView\t2\tsky",
            "SetPipelineState\tlook",
            "Dispatch\t1\t1\t1",
            "ResourceBarrier\t0:UAV",
            "SetPipelineState\tlay",
            "Dispatch\t60\t34\t1",
            "ResourceBarrier\t0:8>64:4294967295",
        ];
        assert_eq!(pass, expected, "pass {i}");
    }
}

pub(super) struct Recorder<'a>(
    pub(super) &'a ID3D12GraphicsCommandList,
    pub(super) &'a Pass,
);

impl Recorder<'_> {
    // Each method forwards the exact arguments under the open-list and lifetime
    // requirements of Pass::commands. No device pointer escapes the call.
    pub(super) unsafe fn ResourceBarrier(&self, values: &[D3D12_RESOURCE_BARRIER]) {
        let mut text = String::from("ResourceBarrier");
        for b in values {
            let flags = b.Flags.0;
            if b.Type == D3D12_RESOURCE_BARRIER_TYPE_TRANSITION {
                // SAFETY: the tag selects the live transition arm. Borrow it in place.
                let t = unsafe { &b.Anonymous.Transition };
                text.push_str(&format!(
                    "\t{flags}:{}>{}:{}",
                    t.StateBefore.0, t.StateAfter.0, t.Subresource
                ));
            } else {
                assert_eq!(b.Type, D3D12_RESOURCE_BARRIER_TYPE_UAV);
                text.push_str(&format!("\t{flags}:UAV"));
            }
        }
        note(text);
        // SAFETY: borrowed barriers and referenced resources are live for this call.
        unsafe { self.0.ResourceBarrier(values) };
    }

    pub(super) unsafe fn SetDescriptorHeaps(&self, heaps: &[Option<ID3D12DescriptorHeap>]) {
        assert_eq!(heaps.len(), 1);
        assert_eq!(heaps[0].as_ref(), Some(&self.1.views));
        note("SetDescriptorHeaps\tviews");
        // SAFETY: the pass owns this heap.
        unsafe { self.0.SetDescriptorHeaps(heaps) };
    }

    pub(super) unsafe fn SetComputeRootSignature(&self, root: &ID3D12RootSignature) {
        assert_eq!(root, &self.1.root);
        note("SetComputeRootSignature\tfog");
        // SAFETY: the pass owns this root signature.
        unsafe { self.0.SetComputeRootSignature(root) };
    }

    pub(super) unsafe fn SetComputeRoot32BitConstants(
        &self,
        root: u32,
        count: u32,
        data: *const std::ffi::c_void,
        offset: u32,
    ) {
        note(format!(
            "SetComputeRoot32BitConstants\t{root}\t{count}\t{offset}"
        ));
        // SAFETY: data points at the pass constants for the duration of this call.
        unsafe {
            self.0
                .SetComputeRoot32BitConstants(root, count, data, offset)
        };
    }

    pub(super) unsafe fn SetComputeRootDescriptorTable(
        &self,
        root: u32,
        handle: D3D12_GPU_DESCRIPTOR_HANDLE,
    ) {
        let delta = handle.ptr.checked_sub(self.1.gpu).unwrap();
        let step = u64::from(self.1.step);
        assert_eq!(delta % step, 0);
        note(format!(
            "SetComputeRootDescriptorTable\t{root}\t{}",
            delta / step
        ));
        // SAFETY: the handle belongs to the bound pass heap.
        unsafe { self.0.SetComputeRootDescriptorTable(root, handle) };
    }

    pub(super) unsafe fn SetComputeRootUnorderedAccessView(&self, root: u32, address: u64) {
        // SAFETY: this pass holds the sky buffer.
        assert_eq!(address, unsafe { self.1.sky.GetGPUVirtualAddress() });
        note(format!("SetComputeRootUnorderedAccessView\t{root}\tsky"));
        // SAFETY: the same live buffer is bound here.
        unsafe { self.0.SetComputeRootUnorderedAccessView(root, address) };
    }

    pub(super) unsafe fn SetPipelineState(&self, pso: &ID3D12PipelineState) {
        let name = if pso == &self.1.look {
            "look"
        } else {
            assert_eq!(pso, &self.1.lay);
            "lay"
        };
        note(format!("SetPipelineState\t{name}"));
        // SAFETY: the pass owns both pipelines.
        unsafe { self.0.SetPipelineState(pso) };
    }

    pub(super) unsafe fn Dispatch(&self, x: u32, y: u32, z: u32) {
        note(format!("Dispatch\t{x}\t{y}\t{z}"));
        // SAFETY: state has been bound by the pass on this list.
        unsafe { self.0.Dispatch(x, y, z) };
    }
}
