//! One command list for what a send runs (geneva, 25 Dec 2026; setting `one_list`).
//!
//! The title's lists, cut into host lists of a bounded length (`crate::list`), the layer's lists ahead of them, behind
//! them and between them were each a list of Direct3D's of their own, 300 to 420 a frame. On the Arc 140T (driver
//! 32.0.101.9261) the start of a list costs the card 20 to 29 us with small draws in it (a small test program: 512 lists of
//! 8 draws 16.6 ms, the same draws in one list 1.8), 45 to 65 in the title's streets, where its programs are fetched
//! anew; setting every state again in the middle of a list costs nothing that can be measured.
//!
//! So those lists are tapes: a [`Tape`] has the interface of a list of Direct3D's and keeps the calls it is given. Where
//! they are sent (`Host::arc_execute`) the tapes of the send are played, in their order, into as few lists of Direct3D's
//! as the command memory grown ahead allows ([`most`], `crate::allocators::ahead`), each from the state a list starts
//! with ([`Left`]).
//!
//! What Direct3D reads at a call is copied at the call: arrays, constants, and the target views, whose slots the layer
//! writes again for the next call ([`Kept`]). What a call names (resources, pipelines, heaps) is its recorder's to keep
//! until the list has run, as for a list of Direct3D's.
//!
//! A list ended the work before it and emptied the card's caches whether that was asked for or not. In one list only
//! the waits recorded do: what the title and the layer need must be in their barriers.
//!
//! A call a tape does not keep (ray tracing, a library that records by itself: [`real`]) turns it into a list of
//! Direct3D's: what it holds is played into one of its own, which takes the calls that follow and is sent as it is. Trial
//! flag `lists_apart`: every tape is one from its start, for the comparison.
//!
//! geneva (30 Dec 2026): the lists of the title's compute queues are tapes too, with the calls and the waits a compute list
//! takes ([`Inner::kind`]). The drawing queue takes those as well, so which of the two runs them can be said when they are
//! sent (`crate::turns::in_line`): they are played into lists of that queue's kind. Nothing in them changes its place there
//! ([`aside`], [`early`]).

use std::cell::UnsafeCell;
use std::collections::VecDeque;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};

use windows::Win32::Foundation::{E_FAIL, E_NOTIMPL, RECT};
use windows::Win32::Graphics::Direct3D::D3D_PRIMITIVE_TOPOLOGY;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT, DXGI_FORMAT_R16_UINT};
use windows::core::{BOOL, GUID, IUnknown, Interface, PCWSTR, Ref, Result, implement};

use crate::allocators::{COMPUTE, DIRECT, LONG, Lease};
use crate::drawcounts::Tally;

mod aside;
mod early;

/// The calls by their number in a tape. A call's first word: its number, [`FLAG`], and 32 bits of it above.
mod op {
    pub const DRAW: u8 = 1;
    pub const DRAW_INDEXED: u8 = 2;
    pub const DISPATCH: u8 = 3;
    pub const MESH: u8 = 4;
    pub const INDIRECT: u8 = 5;
    pub const COPY_BUFFER: u8 = 6;
    pub const COPY_TEXTURE: u8 = 7;
    pub const COPY_RESOURCE: u8 = 8;
    pub const RESOLVE: u8 = 9;
    pub const RESOLVE_REGION: u8 = 10;
    pub const TOPOLOGY: u8 = 11;
    pub const VIEWPORTS: u8 = 12;
    pub const SCISSORS: u8 = 13;
    pub const BLEND: u8 = 14;
    pub const STENCIL: u8 = 15;
    pub const PIPELINE: u8 = 16;
    pub const LEGACY: u8 = 17;
    pub const HEAPS: u8 = 18;
    pub const SIGNATURE: u8 = 19;
    pub const TABLE: u8 = 20;
    pub const CONSTANT: u8 = 21;
    pub const CONSTANTS: u8 = 22;
    pub const ROOT_CONSTANTS: u8 = 23;
    pub const ROOT_READ: u8 = 24;
    pub const ROOT_WRITE: u8 = 25;
    pub const INDEX_BUFFER: u8 = 26;
    pub const VERTEX_BUFFERS: u8 = 27;
    pub const TARGETS: u8 = 28;
    pub const CLEAR_DEPTH: u8 = 29;
    pub const CLEAR_COLOUR: u8 = 30;
    pub const BEGIN_QUERY: u8 = 31;
    pub const END_QUERY: u8 = 32;
    pub const RESOLVE_QUERY: u8 = 33;
    pub const MARKER: u8 = 34;
    pub const BEGIN_EVENT: u8 = 35;
    pub const END_EVENT: u8 = 36;
    pub const DEPTH_BOUNDS: u8 = 37;
    pub const RATE: u8 = 38;
    pub const IMMEDIATE: u8 = 40;
    pub const BARRIER: u8 = 41;
    /// What the work behind it is (`crate::frameout`): nothing is played.
    pub const NOTE: u8 = 42;
    /// What the work behind it reads and writes ([`super::touch`]) or, flagged, what the stop of the title's behind it
    /// names ([`super::stated`]): nothing is played.
    pub const TOUCH: u8 = 43;
}

/// In a call's first word: the one yes or no of the call (graphics and not compute, an array given and not null).
const FLAG: u64 = 1 << 8;
/// In the first word of a call that sets a pipeline: its draws write nothing but their targets ([`light`]).
const LIGHT: u64 = 1 << 9;
/// The same: they are drawn from the triangles all rows of lists share ([`pooled`]).
const POOL: u64 = 1 << 10;

/// What a call counts for towards the length of a list ([`most`]), in the units of `crate::list`'s `Length::Longer`:
/// 128 bytes of the driver's command memory.
mod units {
    pub const WAIT: u32 = 1;
    pub const DRAW: u32 = 3;
    pub const MESH: u32 = 4;
    pub const COPY: u32 = 6;
}

/// The words of a tape.
#[derive(Default)]
struct Words(Vec<u64>);

impl Words {
    fn head(&mut self, op: u8, flag: bool, a: u32) {
        self.0.push(u64::from(op) | if flag { FLAG } else { 0 } | u64::from(a) << 32);
    }

    fn one(&mut self, word: u64) {
        self.0.push(word);
    }

    fn two(&mut self, low: u32, high: u32) {
        self.0.push(u64::from(low) | u64::from(high) << 32);
    }

    /// The `n` values at `from` as they lie in memory, up to a whole word.
    ///
    /// # Safety
    /// `from` holds `n` values (`n` may be 0).
    unsafe fn copy<T>(&mut self, from: *const T, n: usize) {
        const { assert!(align_of::<T>() <= 8) };
        let bytes = n * size_of::<T>();
        if bytes == 0 {
            return;
        }
        let at = self.0.len();
        self.0.resize(at + bytes.div_ceil(8), 0);
        // SAFETY: as the caller says; the words were just made room for.
        unsafe { std::ptr::copy_nonoverlapping(from.cast::<u8>(), self.0.as_mut_ptr().add(at).cast::<u8>(), bytes) };
    }
}

/// A tape's words, read from the start.
struct Reading<'a> {
    words: &'a [u64],
    at: usize,
}

impl Reading<'_> {
    fn one(&mut self) -> u64 {
        let word = self.words[self.at];
        self.at += 1;
        word
    }

    fn two(&mut self) -> (u32, u32) {
        let word = self.one();
        (word as u32, (word >> 32) as u32)
    }

    fn object(&mut self) -> *mut c_void {
        self.one() as usize as *mut c_void
    }

    /// The `n` values [`Words::copy`] put here.
    fn values<T>(&mut self, n: usize) -> *const T {
        let words = (n * size_of::<T>()).div_ceil(8);
        let from = self.words[self.at..self.at + words].as_ptr();
        self.at += words;
        from.cast()
    }

    /// [`Reading::values`], or null where the call was given none.
    fn values_if<T>(&mut self, given: bool, n: usize) -> *const T {
        if given { self.values(n) } else { std::ptr::null() }
    }
}

/// A list of Direct3D's (or another tape) and the tables its methods are in.
#[derive(Clone, Copy)]
struct Calls {
    this: *mut c_void,
    l0: &'static ID3D12GraphicsCommandList_Vtbl,
    l1: &'static ID3D12GraphicsCommandList1_Vtbl,
    l2: &'static ID3D12GraphicsCommandList2_Vtbl,
    l4: &'static ID3D12GraphicsCommandList4_Vtbl,
    l5: &'static ID3D12GraphicsCommandList5_Vtbl,
    l6: &'static ID3D12GraphicsCommandList6_Vtbl,
    l7: &'static ID3D12GraphicsCommandList7_Vtbl,
}

impl Calls {
    /// (Good for as long as `list` is held by whoever keeps this.)
    fn of(list: &ID3D12GraphicsCommandList7) -> Self {
        let this = list.as_raw();
        // SAFETY: an interface pointer points at the address of its method table, which lives as long as the module
        // that made it.
        let l7: &'static ID3D12GraphicsCommandList7_Vtbl = unsafe { &**this.cast::<*const ID3D12GraphicsCommandList7_Vtbl>() };
        let l6 = &l7.base__;
        let l5 = &l6.base__;
        let l4 = &l5.base__;
        let l2 = &l4.base__.base__;
        let l1 = &l2.base__;
        Self { this, l0: &l1.base__, l1, l2, l4, l5, l6, l7 }
    }
}

/// What the tapes played into a list so far left set that a list does not start with.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
struct Left {
    targets: bool,
    blend: bool,
    stencil: bool,
    bounds: bool,
    rate: bool,
    viewports: bool,
    scissors: bool,
    index_buffer: bool,
    /// The vertex buffer slots below this.
    vertex_buffers: u32,
}

/// What "nothing" means in a call that sets a state, said in full. (Direct3D takes a null pointer for it, but the
/// methods of a list may be the driver's own: 32.0.101.9261 reads through that of `OMSetBlendFactor`.)
const NO_FACTOR: [f32; 4] = [1.0; 4];
const NO_COMBINERS: [D3D12_SHADING_RATE_COMBINER; 2] = [D3D12_SHADING_RATE_COMBINER_PASSTHROUGH; 2];
const NO_INDICES: D3D12_INDEX_BUFFER_VIEW = D3D12_INDEX_BUFFER_VIEW { BufferLocation: 0, SizeInBytes: 0, Format: DXGI_FORMAT_R16_UINT };
const NO_VERTICES: [D3D12_VERTEX_BUFFER_VIEW; 32] = [D3D12_VERTEX_BUFFER_VIEW { BufferLocation: 0, SizeInBytes: 0, StrideInBytes: 0 }; 32];

impl Left {
    /// Puts back the state Direct3D starts a list with, as far as it is not. (A pipeline, a root signature and heaps
    /// have no such state a draw could run with: every recorder sets them.)
    ///
    /// # Safety
    /// `on` is an open list.
    unsafe fn put_back(&mut self, on: &Calls) {
        let left = std::mem::take(self);
        let t = on.this;
        // SAFETY: as the caller says; arrays of one entry, or none.
        unsafe {
            if left.targets {
                (on.l0.OMSetRenderTargets)(t, 0, std::ptr::null(), false.into(), std::ptr::null());
            }
            if left.blend {
                (on.l0.OMSetBlendFactor)(t, NO_FACTOR.as_ptr());
            }
            if left.stencil {
                (on.l0.OMSetStencilRef)(t, 0);
            }
            if left.bounds {
                (on.l1.OMSetDepthBounds)(t, 0.0, 1.0);
            }
            if left.rate {
                (on.l5.RSSetShadingRate)(t, D3D12_SHADING_RATE_1X1, NO_COMBINERS.as_ptr());
            }
            if left.viewports {
                (on.l0.RSSetViewports)(t, 1, &D3D12_VIEWPORT::default());
            }
            if left.scissors {
                (on.l0.RSSetScissorRects)(t, 1, &RECT::default());
            }
            if left.index_buffer {
                (on.l0.IASetIndexBuffer)(t, &NO_INDICES);
            }
            if left.vertex_buffers > 0 {
                (on.l0.IASetVertexBuffers)(t, 0, left.vertex_buffers.min(32), NO_VERTICES.as_ptr());
            }
        }
    }
}

/// Bytes of one barrier of a group of type `kind`.
fn barrier_size(kind: D3D12_BARRIER_TYPE) -> usize {
    match kind {
        D3D12_BARRIER_TYPE_GLOBAL => size_of::<D3D12_GLOBAL_BARRIER>(),
        D3D12_BARRIER_TYPE_TEXTURE => size_of::<D3D12_TEXTURE_BARRIER>(),
        D3D12_BARRIER_TYPE_BUFFER => size_of::<D3D12_BUFFER_BARRIER>(),
        other => crate::host::fail(format_args!("a recorded list was given a barrier of type {}", other.0)),
    }
}

/// Plays the calls in `words` into the open list `on`; `left` is told what they set, and `tally` counts what each draw
/// lights.
///
/// # Safety
/// `words` is a whole tape, what its calls name is live, and nothing else records into `on`.
unsafe fn play(words: &[u64], on: &Calls, left: &mut Left, tally: &mut Option<Tally>) {
    let t = on.this;
    let mut p = Reading { words, at: 0 };
    // SAFETY (all below): the calls as they were given, their arrays as they were copied.
    while p.at < words.len() {
        let head = p.one();
        let (flag, a) = (head & FLAG != 0, (head >> 32) as u32);
        let counted = tally.as_mut().and_then(|t| match head as u8 {
            op::DRAW | op::DRAW_INDEXED | op::MESH | op::INDIRECT => Some(t.begin()),
            op::BEGIN_QUERY => {
                t.other(1);
                None
            }
            op::END_QUERY if a == D3D12_QUERY_TYPE_TIMESTAMP.0 as u32 => None,
            op::END_QUERY => {
                t.other(-1);
                None
            }
            _ => None,
        });
        unsafe {
            match head as u8 {
                op::DRAW => {
                    let (instances, first) = p.two();
                    let first_instance = p.one() as u32;
                    (on.l0.DrawInstanced)(t, a, instances, first, first_instance);
                }
                op::DRAW_INDEXED => {
                    let (instances, first) = p.two();
                    let (base, first_instance) = p.two();
                    (on.l0.DrawIndexedInstanced)(t, a, instances, first, base as i32, first_instance);
                }
                op::DISPATCH => {
                    let (y, z) = p.two();
                    (on.l0.Dispatch)(t, a, y, z);
                }
                op::MESH => {
                    let (y, z) = p.two();
                    (on.l6.DispatchMesh)(t, a, y, z);
                }
                op::INDIRECT => {
                    let (signature, arguments, at) = (p.object(), p.object(), p.one());
                    let (count, count_at) = (p.object(), p.one());
                    (on.l0.ExecuteIndirect)(t, signature, a, arguments, at, count, count_at);
                }
                op::COPY_BUFFER => {
                    let (to, to_at) = (p.object(), p.one());
                    let (from, from_at) = (p.object(), p.one());
                    (on.l0.CopyBufferRegion)(t, to, to_at, from, from_at, p.one());
                }
                op::COPY_TEXTURE => {
                    let (x, y) = p.two();
                    let (to, from) = (p.values(1), p.values(1));
                    let part = p.values_if(flag, 1);
                    (on.l0.CopyTextureRegion)(t, to, x, y, a, from, part);
                }
                op::COPY_RESOURCE => {
                    let to = p.object();
                    (on.l0.CopyResource)(t, to, p.object());
                }
                op::RESOLVE => {
                    let (to, from) = (p.object(), p.object());
                    let (to_part, from_part) = p.two();
                    (on.l0.ResolveSubresource)(t, to, to_part, from, from_part, DXGI_FORMAT(a as i32));
                }
                op::RESOLVE_REGION => {
                    let (to, from) = (p.object(), p.object());
                    let (to_part, from_part) = p.two();
                    let (x, y) = p.two();
                    let mode = p.one() as i32;
                    let part = p.values_if(flag, 1);
                    (on.l1.ResolveSubresourceRegion)(t, to, to_part, x, y, from, from_part, part, DXGI_FORMAT(a as i32), D3D12_RESOLVE_MODE(mode));
                }
                op::TOPOLOGY => (on.l0.IASetPrimitiveTopology)(t, D3D_PRIMITIVE_TOPOLOGY(a as i32)),
                op::VIEWPORTS => {
                    left.viewports = true;
                    (on.l0.RSSetViewports)(t, a, p.values(a as usize));
                }
                op::SCISSORS => {
                    left.scissors = true;
                    (on.l0.RSSetScissorRects)(t, a, p.values(a as usize));
                }
                op::BLEND => {
                    left.blend = flag;
                    (on.l0.OMSetBlendFactor)(t, if flag { p.values(4) } else { NO_FACTOR.as_ptr() });
                }
                op::STENCIL => {
                    left.stencil = a != 0;
                    (on.l0.OMSetStencilRef)(t, a);
                }
                op::PIPELINE => (on.l0.SetPipelineState)(t, p.object()),
                op::LEGACY => (on.l0.ResourceBarrier)(t, a, p.values(a as usize)),
                op::HEAPS => (on.l0.SetDescriptorHeaps)(t, a, p.values(a as usize)),
                op::SIGNATURE if flag => (on.l0.SetGraphicsRootSignature)(t, p.object()),
                op::SIGNATURE => (on.l0.SetComputeRootSignature)(t, p.object()),
                op::TABLE => {
                    let at = D3D12_GPU_DESCRIPTOR_HANDLE { ptr: p.one() };
                    if flag { (on.l0.SetGraphicsRootDescriptorTable)(t, a, at) } else { (on.l0.SetComputeRootDescriptorTable)(t, a, at) }
                }
                op::CONSTANT => {
                    let (value, at) = p.two();
                    if flag { (on.l0.SetGraphicsRoot32BitConstant)(t, a, value, at) } else { (on.l0.SetComputeRoot32BitConstant)(t, a, value, at) }
                }
                op::CONSTANTS => {
                    let (n, at) = p.two();
                    let values = p.values::<u32>(n as usize).cast();
                    if flag { (on.l0.SetGraphicsRoot32BitConstants)(t, a, n, values, at) } else { (on.l0.SetComputeRoot32BitConstants)(t, a, n, values, at) }
                }
                op::ROOT_CONSTANTS if flag => (on.l0.SetGraphicsRootConstantBufferView)(t, a, p.one()),
                op::ROOT_CONSTANTS => (on.l0.SetComputeRootConstantBufferView)(t, a, p.one()),
                op::ROOT_READ if flag => (on.l0.SetGraphicsRootShaderResourceView)(t, a, p.one()),
                op::ROOT_READ => (on.l0.SetComputeRootShaderResourceView)(t, a, p.one()),
                op::ROOT_WRITE if flag => (on.l0.SetGraphicsRootUnorderedAccessView)(t, a, p.one()),
                op::ROOT_WRITE => (on.l0.SetComputeRootUnorderedAccessView)(t, a, p.one()),
                op::INDEX_BUFFER => {
                    left.index_buffer = flag;
                    (on.l0.IASetIndexBuffer)(t, if flag { p.values(1) } else { &NO_INDICES });
                }
                op::VERTEX_BUFFERS => {
                    let n = p.one() as u32;
                    left.vertex_buffers = left.vertex_buffers.max(a.saturating_add(n));
                    (on.l0.IASetVertexBuffers)(t, a, if flag { n } else { n.min(32) }, if flag { p.values(n as usize) } else { NO_VERTICES.as_ptr() });
                }
                op::TARGETS => {
                    left.targets = a > 0 || flag;
                    let colours = p.values::<D3D12_CPU_DESCRIPTOR_HANDLE>(a as usize);
                    let depth = p.values_if(flag, 1);
                    (on.l0.OMSetRenderTargets)(t, a, if a > 0 { colours } else { std::ptr::null() }, false.into(), depth);
                }
                op::CLEAR_DEPTH => {
                    let view = D3D12_CPU_DESCRIPTOR_HANDLE { ptr: p.one() as usize };
                    let (depth, stencil) = p.two();
                    let n = p.one() as u32;
                    let parts = p.values_if(n > 0, n as usize);
                    (on.l0.ClearDepthStencilView)(t, view, D3D12_CLEAR_FLAGS(a as i32), f32::from_bits(depth), stencil as u8, n, parts);
                }
                op::CLEAR_COLOUR => {
                    let view = D3D12_CPU_DESCRIPTOR_HANDLE { ptr: p.one() as usize };
                    let colour = p.values(4);
                    (on.l0.ClearRenderTargetView)(t, view, colour, a, p.values_if(a > 0, a as usize));
                }
                op::BEGIN_QUERY => {
                    let heap = p.object();
                    (on.l0.BeginQuery)(t, heap, D3D12_QUERY_TYPE(a as i32), p.one() as u32);
                }
                op::END_QUERY => {
                    let heap = p.object();
                    (on.l0.EndQuery)(t, heap, D3D12_QUERY_TYPE(a as i32), p.one() as u32);
                }
                op::RESOLVE_QUERY => {
                    let (heap, to, at) = (p.object(), p.object(), p.one());
                    let (first, n) = p.two();
                    (on.l0.ResolveQueryData)(t, heap, D3D12_QUERY_TYPE(a as i32), first, n, to, at);
                }
                op::MARKER | op::BEGIN_EVENT => {
                    let bytes = p.one() as u32;
                    let data = p.values_if::<u8>(flag, bytes as usize).cast();
                    if head as u8 == op::MARKER { (on.l0.SetMarker)(t, a, data, bytes) } else { (on.l0.BeginEvent)(t, a, data, bytes) }
                }
                op::END_EVENT => (on.l0.EndEvent)(t),
                op::DEPTH_BOUNDS => {
                    let (low, high) = (f32::from_bits(a), f32::from_bits(p.one() as u32));
                    left.bounds = low != 0.0 || high != 1.0;
                    (on.l1.OMSetDepthBounds)(t, low, high);
                }
                op::RATE => {
                    left.rate = a != 0 || flag;
                    (on.l5.RSSetShadingRate)(t, D3D12_SHADING_RATE(a as i32), if flag { p.values(2) } else { NO_COMBINERS.as_ptr() });
                }
                op::IMMEDIATE => {
                    let values = p.values(a as usize);
                    (on.l2.WriteBufferImmediate)(t, a, values, p.values_if(flag, a as usize));
                }
                op::BARRIER => {
                    let mut few = [D3D12_BARRIER_GROUP::default(); 4];
                    let mut many = Vec::new();
                    let groups = if a as usize <= few.len() {
                        &mut few[..a as usize]
                    } else {
                        many.resize(a as usize, D3D12_BARRIER_GROUP::default());
                        &mut many[..]
                    };
                    for group in groups.iter_mut() {
                        let (kind, n) = p.two();
                        let kind = D3D12_BARRIER_TYPE(kind as i32);
                        let from = p.values::<u8>(n as usize * barrier_size(kind));
                        *group = D3D12_BARRIER_GROUP {
                            Type: kind,
                            NumBarriers: n,
                            // (Three pointers in one place, whichever type it is.)
                            Anonymous: D3D12_BARRIER_GROUP_0 { pGlobalBarriers: from.cast() },
                        };
                    }
                    (on.l7.Barrier)(t, a, groups.as_ptr());
                }
                op::NOTE => {}
                op::TOUCH => {
                    p.one();
                    p.values::<[u64; 4]>(a as usize);
                }
                other => crate::host::fail(format_args!("a recorded list holds call {other} at word {} of {}", p.at - 1, words.len())),
            }
        }
        if let (Some(tally), Some(place)) = (tally.as_ref(), counted) {
            tally.end(place);
        }
    }
}

/// The heaps the target views named by tapes are copied to, in pieces of [`PIECE`] a tape takes and gives back.
struct Views {
    heaps: Vec<ID3D12DescriptorHeap>,
    free: Vec<usize>,
}

const PIECE: usize = 16;
const PIECES: usize = 512;
const VIEW_KINDS: [D3D12_DESCRIPTOR_HEAP_TYPE; 2] = [D3D12_DESCRIPTOR_HEAP_TYPE_RTV, D3D12_DESCRIPTOR_HEAP_TYPE_DSV];
const COLOUR: usize = 0;
const DEPTH: usize = 1;

static VIEWS: [Mutex<Views>; 2] = [const { Mutex::new(Views { heaps: Vec::new(), free: Vec::new() }) }; 2];

fn view_step(device: &ID3D12Device, which: usize) -> usize {
    static STEP: [OnceLock<usize>; 2] = [const { OnceLock::new() }; 2];
    // SAFETY: a plain query.
    *STEP[which].get_or_init(|| unsafe { device.GetDescriptorHandleIncrementSize(VIEW_KINDS[which]) } as usize)
}

/// A piece of [`PIECE`] free places.
fn view_piece(device: &ID3D12Device, which: usize) -> usize {
    let mut views = VIEWS[which].lock().unwrap_or_else(|e| e.into_inner());
    if views.free.is_empty() {
        let desc = D3D12_DESCRIPTOR_HEAP_DESC { Type: VIEW_KINDS[which], NumDescriptors: (PIECE * PIECES) as u32, ..Default::default() };
        // SAFETY: plain object creation and a query of it.
        let (heap, start) = unsafe {
            let heap: ID3D12DescriptorHeap = device
                .CreateDescriptorHeap(&desc)
                .unwrap_or_else(|e| crate::host::fail(format_args!("no heap for the target views of recorded lists ({e})")));
            let start = heap.GetCPUDescriptorHandleForHeapStart().ptr;
            (heap, start)
        };
        let step = view_step(device, which);
        views.free.extend((0..PIECES).rev().map(|i| start + i * PIECE * step));
        views.heaps.push(heap);
    }
    views.free.pop().unwrap_or_else(|| crate::host::fail(format_args!("no place for the target views of a recorded list")))
}

/// The target views a tape names, copied when they were named: the places taken and how many are used.
#[derive(Default)]
struct Kept {
    pieces: Vec<usize>,
    used: usize,
}

struct Inner {
    device: Option<ID3D12Device>,
    /// What it is recorded for: a drawing queue's list ([`DIRECT`]) or a compute queue's ([`COMPUTE`]).
    kind: usize,
    words: Words,
    /// Of the calls in `words` ([`units`]).
    units: u32,
    /// The last [`op::NOTE`], and one more; 0: none.
    noted: u32,
    /// Dispatches told with what they touch ([`touch`]).
    told: u32,
    /// Where the last [`op::PIPELINE`] is in `words`, and one more; 0: none.
    pipeline_at: usize,
    /// It is a step of the layer's ([`step`]): whether it writes the triangles all rows share.
    step: Option<bool>,
    kept: [Kept; 2],
    open: bool,
    /// Where calls go in place of `words`: `own`, once this is a list of Direct3D's.
    through: Option<Calls>,
    /// The list of Direct3D's of its own, made when it is first needed, and the allocator it records on.
    own: Option<ID3D12GraphicsCommandList7>,
    lease: Option<Lease>,
}

impl Inner {
    /// Nothing of the last recording is kept.
    fn forget(&mut self) {
        // (The room of a tape that was once very long is given back.)
        if self.words.0.capacity() > 1 << 18 && self.words.0.len() < 1 << 16 {
            self.words.0 = Vec::new();
        }
        self.words.0.clear();
        (self.units, self.noted, self.told) = (0, 0, 0);
        (self.pipeline_at, self.step) = (0, None);
        self.through = None;
        self.lease = None;
        self.open = false;
        for (which, kept) in self.kept.iter_mut().enumerate() {
            kept.used = 0;
            if !kept.pieces.is_empty() {
                VIEWS[which].lock().unwrap_or_else(|e| e.into_inner()).free.append(&mut kept.pieces);
            }
        }
    }

    /// The view at `from`, which its owner writes again after this call, in a place of this tape's.
    fn keep(&mut self, which: usize, from: usize) -> u64 {
        // (None only where a test has no card.)
        let Some(device) = &self.device else { return from as u64 };
        let kept = &mut self.kept[which];
        if kept.used == kept.pieces.len() * PIECE {
            kept.pieces.push(view_piece(device, which));
        }
        let at = kept.pieces[kept.used / PIECE] + kept.used % PIECE * view_step(device, which);
        kept.used += 1;
        // SAFETY: a view the caller just made, and a place no one else writes or reads.
        unsafe {
            device.CopyDescriptorsSimple(1, D3D12_CPU_DESCRIPTOR_HANDLE { ptr: at }, D3D12_CPU_DESCRIPTOR_HANDLE { ptr: from }, VIEW_KINDS[which]);
        }
        at as u64
    }

    /// From here on a list of Direct3D's, what was recorded so far played into it.
    fn go_real(&mut self) -> Result<Calls> {
        if let Some(on) = self.through {
            return Ok(on);
        }
        let own = match &self.own {
            Some(own) => own.clone(),
            None => {
                let Some(device) = &self.device else { return Err(E_NOTIMPL.into()) };
                let own: ID3D12GraphicsCommandList7 = crate::allocators::closed_list(self.kind, device)?.cast()?;
                self.own.insert(own).clone()
            }
        };
        let list: ID3D12GraphicsCommandList = own.cast()?;
        #[cfg(feature = "diagnostics")]
        crate::passes::watch(&list);
        let lease = crate::allocators::open(self.kind, &list)?;
        let on = Calls::of(&own);
        // SAFETY: a list just opened, and this tape as it was recorded.
        unsafe { play(&self.words.0, &on, &mut Left::default(), &mut None) };
        self.words.0.clear();
        self.pipeline_at = 0;
        self.lease = Some(lease);
        self.through = Some(on);
        Ok(on)
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        self.forget();
    }
}

/// A list that keeps its calls until it is sent, or passes them on.
#[implement(ID3D12GraphicsCommandList7)]
pub(crate) struct Tape {
    /// (A list is recorded by one thread at a time, and by none while it is sent: Direct3D's rule for lists.)
    inner: UnsafeCell<Inner>,
}

impl Tape {
    #[allow(clippy::mut_from_ref)]
    fn me(&self) -> &mut Inner {
        // SAFETY: the rule at the field: no two threads are in a list's calls at once, and no call of a list leads to
        // another of the same.
        unsafe { &mut *self.inner.get() }
    }

    fn real(&self) -> Calls {
        self.me().go_real().unwrap_or_else(|e| crate::host::fail(format_args!("a recorded list could not be made one of Direct3D's ({e})")))
    }
}

/// Every tape as a list of Direct3D's of its own, as before.
static APART: crate::trial::Quick = crate::trial::Quick::new("lists_apart");

/// Whether the title's lists of `kind`, and those of ours that go among them, are tapes.
pub(crate) fn wanted(kind: usize) -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    (kind == DIRECT || kind == COMPUTE)
        && *ON.get_or_init(|| {
            let on = larp_core::config::active().one_list.unwrap_or(false);
            if on {
                tracing::info!(units = longest(), "host lists: what a send runs is recorded into one list of the card's, up to this length (one_list)");
            }
            on
        })
}

/// The length a list may have on a common allocator, in [`units`]: three quarters of what one is grown for
/// (`crate::allocators::ahead`). Longer ones go on [`LONG`] ones.
pub(crate) const COMMON: u32 = 768;

/// The longest list tapes are played into (`one_list_units`; [`COMMON`] when not set).
///
/// A street's 47 sends took 82 to 97 lists of 768 units: every end of one stops the card and empties its caches, its
/// programs' code too, 45 to 65 us where the next is a draw of the title's. With 3,072 they take 47 to 61 (counted in
/// ten recorded frames, 25 Dec 2026).
pub(crate) fn longest() -> u32 {
    static UNITS: OnceLock<u32> = OnceLock::new();
    *UNITS.get_or_init(|| larp_core::config::active().one_list_units.unwrap_or(COMMON))
}

/// [`longest`], or [`COMMON`] for the comparison (trial flag `short_rows`).
fn most() -> u32 {
    static SHORT: crate::trial::Quick = crate::trial::Quick::new("short_rows");
    if SHORT.on() { longest().min(COMMON) } else { longest() }
}

/// A new tape for lists of `kind`, closed and empty ([`begin`]).
pub(crate) fn new(device: &ID3D12Device, kind: usize) -> Result<ID3D12GraphicsCommandList> {
    made(Some(device.clone()), kind).cast()
}

fn made(device: Option<ID3D12Device>, kind: usize) -> ID3D12GraphicsCommandList7 {
    Tape {
        inner: UnsafeCell::new(Inner {
            device,
            kind,
            words: Words::default(),
            units: 0,
            noted: 0,
            told: 0,
            pipeline_at: 0,
            step: None,
            kept: Default::default(),
            open: false,
            through: None,
            own: None,
            lease: None,
        }),
    }
    .into()
}

/// `list` as a tape, if it is one.
fn tape(list: &impl Interface) -> Option<&Tape_Impl> {
    list.cast_object_ref::<Tape>().ok()
}

pub(crate) fn is(list: &ID3D12GraphicsCommandList) -> bool {
    tape(list).is_some()
}

/// Whether `list` is a recording still, so that the drawing queue can run it whatever it was recorded for.
pub(crate) fn movable(list: &ID3D12GraphicsCommandList) -> bool {
    tape(list).is_some_and(|t| t.me().through.is_none())
}

thread_local! {
    /// This thread sends work of the title's compute queues to the drawing queue ([`moved`]).
    static MOVED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Runs `f`, which sends recordings of the title's compute queues to the drawing queue: what the layer opens for them meanwhile
/// stays a recording too, whatever a test flag says by now.
pub(crate) fn moved(f: impl FnOnce()) {
    MOVED.set(true);
    f();
    MOVED.set(false);
}

/// Opens `list` if it is a tape: whether it is.
pub(crate) fn begin(list: &ID3D12GraphicsCommandList) -> Result<bool> {
    let Some(tape) = tape(list) else { return Ok(false) };
    let me = tape.me();
    me.forget();
    if APART.on() && !MOVED.get() {
        me.go_real()?;
    }
    me.open = true;
    Ok(true)
}

/// The recording of the tape `list` is done with: it will not be sent again.
pub(crate) fn let_go(list: &ID3D12GraphicsCommandList) {
    if let Some(tape) = tape(list) {
        tape.me().forget();
    }
}

/// The open list of Direct3D's behind `list`, for a library that records into it by itself: `list`, or if it is a tape
/// the one it is from here on.
pub(crate) fn real(list: &ID3D12GraphicsCommandList) -> *mut c_void {
    tape(list).map_or(list.as_raw(), |t| t.real().this)
}

/// geneva (28 Dec 2026): how long the recording in `list` is by now; `None` where it is a list of Direct3D's.
pub(crate) fn place(list: &ID3D12GraphicsCommandList) -> Option<usize> {
    let me = tape(list)?.me();
    me.through.is_none().then_some(me.words.0.len())
}

/// The closed recording in `list` will be played without the dispatch that ends at `program` ([`place`]) and without the
/// copy of the layer's between the places `copy`, from its wait ahead to the one that takes that back: whether it will.
pub(crate) fn leave_out(list: &ID3D12GraphicsCommandList, program: usize, copy: Option<(usize, usize)>) -> bool {
    let Some(tape) = tape(list) else { return false };
    let me = tape.me();
    me.through.is_none() && emptied(&mut me.words.0, program, copy)
}

/// [`leave_out`], of the words: the dispatch is one of no groups (what was told of it stays true), the copy and its waits are
/// notes, which play nothing; what else stands between those places stays. False, and nothing is changed, where no dispatch ends at
/// `program`.
fn emptied(words: &mut [u64], program: usize, copy: Option<(usize, usize)>) -> bool {
    let Some(at) = program.checked_sub(2).filter(|&at| at + 2 <= words.len() && words[at] as u8 == op::DISPATCH) else {
        return false;
    };
    // (Its first count stands above the call's number and marks.)
    words[at] &= u64::from(u32::MAX);
    if let Some((mut from, to)) = copy {
        while from < to.min(words.len()) {
            let n = aside::length(words, from);
            if matches!(words[from] as u8, op::LEGACY | op::COPY_RESOURCE | op::COPY_TEXTURE) {
                words[from..from + n].fill(u64::from(op::NOTE));
            }
            from += n;
        }
    }
    true
}

/// What the work recorded into `list` from here on is, for `crate::frameout`.
pub(crate) fn note(list: &ID3D12GraphicsCommandList, name: impl FnOnce() -> String) {
    let Some(tape) = tape(list) else { return };
    let me = tape.me();
    if me.through.is_some() {
        return;
    }
    let number = crate::frameout::name(name());
    if me.noted != number + 1 {
        me.noted = number + 1;
        me.words.head(op::NOTE, false, number);
    }
}

/// The draws of the pipeline set last in `list` write nothing but their targets. (Of any other, a step of the layer's
/// takes it that they do: [`early`].)
pub(crate) fn light(list: &ID3D12GraphicsCommandList) {
    marked(list, LIGHT);
}

/// Draws of the pipeline set last in `list` are of the triangles all rows of lists share (`crate::native`).
pub(crate) fn pooled(list: &ID3D12GraphicsCommandList) {
    marked(list, POOL);
}

fn marked(list: &ID3D12GraphicsCommandList, mark: u64) {
    let Some(tape) = tape(list) else { return };
    let me = tape.me();
    if let Some(at) = me.pipeline_at.checked_sub(1) {
        me.words.0[at] |= mark;
    }
}

/// `list` is a step of the layer's, made for lists behind it: it may be played ahead of draws before it ([`early`]).
/// `shared`: it writes in the triangles all rows of lists share where another row's may lie (`crate::native::Span`).
/// (Its caller sees to it that it depends on no layout of a
/// picture, and that none of the lists it is for runs ahead of it in the same send.)
pub(crate) fn step(list: &ID3D12GraphicsCommandList, shared: bool) {
    if let Some(tape) = tape(list) {
        tape.me().step = Some(shared);
    }
}

/// Whether every dispatch is told with what it touches, and those that do not need each other are played side by side
/// ([`aside`]): `side_by_side`, or trial flag `aside`; `in_order`: not, for the comparison.
pub(crate) fn side_by_side() -> bool {
    static ASIDE: crate::trial::Quick = crate::trial::Quick::new("aside");
    static IN_ORDER: crate::trial::Quick = crate::trial::Quick::new("in_order");
    static SET: OnceLock<bool> = OnceLock::new();
    let set = *SET.get_or_init(|| {
        let on = larp_core::config::active().side_by_side.unwrap_or(false);
        if on {
            tracing::info!("host lists: dispatches that do not need each other run side by side (side_by_side)");
        }
        on
    });
    (set || ASIDE.on()) && !IN_ORDER.on()
}

/// What the next work recorded into `list` reads and writes (`crate::draw`'s touches), for `crate::frameout` and
/// [`aside`]; `compute`: it is a dispatch; `unknown`: what of it the touches leave out.
pub(crate) fn touch(list: &ID3D12GraphicsCommandList, compute: bool, unknown: u32, touches: &[[u64; 4]]) {
    if compute && let Some(tape) = tape(list) {
        tape.me().told += 1;
    }
    told(list, false, unknown | if compute { aside::COMPUTE } else { 0 }, touches);
}

/// What the next stop recorded into `list`, one of the title's, names (`crate::barriers`), for `crate::frameout`.
pub(crate) fn stated(list: &ID3D12GraphicsCommandList, entries: &[[u64; 4]]) {
    told(list, true, 0, entries);
}

fn told(list: &ID3D12GraphicsCommandList, stop: bool, unknown: u32, touches: &[[u64; 4]]) {
    let Some(tape) = tape(list) else { return };
    let me = tape.me();
    if me.through.is_some() {
        return;
    }
    me.words.head(op::TOUCH, stop, touches.len() as u32);
    me.words.one(unknown.into());
    // SAFETY: a slice.
    unsafe { me.words.copy(touches.as_ptr(), touches.len()) };
}

/// At each picture shown.
pub(crate) fn frame() {
    crate::frameout::frame(FRAME.swap(0, Relaxed) as usize);
    crate::drawcounts::shown();
}

/// The words sent since the last picture shown.
static FRAME: AtomicU64 = AtomicU64::new(0);

/// A list of Direct3D's that tapes are played into.
struct Joined {
    list: ID3D12GraphicsCommandList7,
    lease: Option<Lease>,
    /// The queue's fence value behind the send it went in.
    value: u64,
}

/// Those the card may still run, by queue, in the order they were sent; and those it is done with, the compute lists apart.
static SENT: [Mutex<VecDeque<Joined>>; 2] = [const { Mutex::new(VecDeque::new()) }; 2];
static IDLE: [Mutex<Vec<ID3D12GraphicsCommandList7>>; 2] = [const { Mutex::new(Vec::new()) }; 2];

fn idle(kind: usize) -> std::sync::MutexGuard<'static, Vec<ID3D12GraphicsCommandList7>> {
    IDLE[usize::from(kind == COMPUTE)].lock().unwrap_or_else(|e| e.into_inner())
}

/// Since the last report, by queue: sends with tapes, tapes, empty tapes, lists they were played into, tapes sent as lists of
/// their own, words, nanoseconds.
static COUNTS: [[AtomicU64; 7]; 2] = [const { [const { AtomicU64::new(0) }; 7] }; 2];

/// `lists`, about to be sent to host queue `queue`, with every row of tapes among them played into lists of Direct3D's;
/// `None` where no tape is among them. `reached` is the queue's fence value now, `value` one that will be signalled
/// behind this send. (Under the submission lock.)
pub(crate) fn join(
    device: &ID3D12Device,
    queue: usize,
    lists: &[Option<ID3D12CommandList>],
    now: (u64, u64),
) -> Option<Vec<Option<ID3D12CommandList>>> {
    // The kind of list the queue takes.
    let kind = if queue == crate::queues::COMPUTE && crate::queues::true_compute() { COMPUTE } else { DIRECT };
    join_as(device, (queue, kind), lists, now)
}

/// [`join`] into lists of `kind`.
fn join_as(
    device: &ID3D12Device,
    (queue, kind): (usize, usize),
    lists: &[Option<ID3D12CommandList>],
    (reached, value): (u64, u64),
) -> Option<Vec<Option<ID3D12CommandList>>> {
    crate::frameout::send(queue, lists.iter().flatten().map(|l| {
        let me: &Inner = tape(l)?.me();
        me.through.is_none().then_some(&me.words.0[..])
    }));
    if !lists.iter().flatten().any(|l| tape(l).is_some()) {
        return None;
    }
    let begun = std::time::Instant::now();
    let mut sent = SENT[queue].lock().unwrap_or_else(|e| e.into_inner());
    while sent.front().is_some_and(|j| j.value <= reached) {
        if let Some(mut done) = sent.pop_front() {
            // (Its allocator is reset and goes to whoever asks next.)
            done.lease = None;
            idle(kind).push(done.list);
        }
    }
    let mut out: Vec<Option<ID3D12CommandList>> = Vec::with_capacity(4);
    let mut row: Vec<&Inner> = Vec::new();
    let mut length = 0u32;
    let mut counts = [1u64, 0, 0, 0, 0, 0];
    let counted = queue == 0 && crate::frameout::taking();
    let mut end_row = |row: &mut Vec<&Inner>, out: &mut Vec<Option<ID3D12CommandList>>, made: &mut u64| {
        if row.is_empty() {
            return;
        }
        match played(device, row, counted, kind) {
            Ok(joined) => {
                out.push(joined.list.cast().ok());
                sent.push_back(Joined { value, ..joined });
            }
            Err(e) => crate::host::fail(format_args!("{} recorded lists could not be played into one of the card's ({e}): a command in them was invalid", row.len())),
        }
        *made += 1;
        row.clear();
    };
    for list in lists.iter().flatten() {
        let Some(tape) = tape(list) else {
            end_row(&mut row, &mut out, &mut counts[3]);
            length = 0;
            out.push(Some(list.clone()));
            continue;
        };
        let me: &Inner = tape.me();
        if me.open {
            crate::host::fail(format_args!("a recorded list was sent before it was closed"));
        }
        // (A drawing queue's list has calls a compute queue does not take, and a list of Direct3D's own is of one kind.)
        if me.kind != kind && (kind == COMPUTE || me.through.is_some()) {
            crate::host::fail(format_args!("a list recorded for the other queue was sent to the {} queue", crate::queues::name(queue)));
        }
        if me.through.is_some() {
            end_row(&mut row, &mut out, &mut counts[3]);
            length = 0;
            out.push(me.own.as_ref().and_then(|own| own.cast().ok()));
            counts[4] += 1;
            continue;
        }
        if me.words.0.is_empty() {
            counts[2] += 1;
            continue;
        }
        // (One given twice keeps the end of a list between its two runs: what the first has the card read, the second
        // writes again.)
        // (What a compute allocator is grown for is a list of the common length.)
        let most = if kind == COMPUTE { COMMON } else { most() };
        if !row.is_empty() && (length.saturating_add(me.units) > most || row.iter().any(|&r| std::ptr::eq(r, me))) {
            end_row(&mut row, &mut out, &mut counts[3]);
            length = 0;
        }
        length = length.saturating_add(me.units);
        counts[1] += 1;
        counts[5] += me.words.0.len() as u64;
        row.push(me);
    }
    end_row(&mut row, &mut out, &mut counts[3]);
    for (total, n) in COUNTS[queue].iter().zip(counts) {
        total.fetch_add(n, Relaxed);
    }
    COUNTS[queue][6].fetch_add(begun.elapsed().as_nanos() as u64, Relaxed);
    if queue == crate::queues::GRAPHICS {
        FRAME.fetch_add(counts[5], Relaxed);
    }
    Some(out)
}

/// Plays `tapes` into the open list `on`, each from the state a list starts with; with `side` the dispatches in them that
/// do not need each other side by side.
///
/// # Safety
/// As for [`play`].
unsafe fn play_row(tapes: &[&[u64]], side: bool, on: &Calls, tally: &mut Option<Tally>) {
    let mut done = aside::Done::default();
    let pieces = if side { aside::aside(tapes, &mut done) } else { None };
    let pieces = pieces.unwrap_or_else(|| (0..tapes.len()).flat_map(|i| [aside::Piece::Begin, aside::Piece::Same(i, 0, tapes[i].len())]).collect());
    for (total, n) in ASIDE.iter().zip([done.rows, done.works, done.stops, done.left]) {
        total.fetch_add(n.into(), Relaxed);
    }
    let mut left = Left::default();
    for piece in &pieces {
        // SAFETY: as the caller says; a piece is whole calls of the tapes, or made of their words.
        unsafe {
            match piece {
                aside::Piece::Begin => left.put_back(on),
                aside::Piece::Same(tape, from, to) => play(&tapes[*tape][*from..*to], on, &mut left, tally),
                aside::Piece::Made(words) => play(words, on, &mut left, tally),
            }
        }
    }
}

/// The tapes of `row`, one after another, in one closed list of Direct3D's of `kind`; `counted`: with what each draw lights.
fn played(device: &ID3D12Device, row: &[&Inner], counted: bool, kind: usize) -> Result<Joined> {
    let kept = idle(kind).pop();
    let list = match kept {
        Some(list) => list,
        None => crate::allocators::closed_list(kind, device)?.cast()?,
    };
    let base: ID3D12GraphicsCommandList = list.cast()?;
    #[cfg(feature = "diagnostics")]
    crate::passes::watch(&base);
    // (One tape longer than a list may be is as long as its recorder made it, on the longest there are.)
    let units: u32 = row.iter().fold(0, |n, t| n.saturating_add(t.units));
    let long = kind == DIRECT && units > COMMON && longest() > COMMON;
    let lease = crate::allocators::open(if long { LONG } else { kind }, &base)?;
    let on = Calls::of(&list);
    let mut tally = if counted { Tally::open(device, &base) } else { None };
    let tapes: Vec<&[u64]> = row.iter().map(|t| &t.words.0[..]).collect();
    // (Frames counted or timed keep the order of their lists: a query keeps a step behind itself.)
    static IN_PLACE: crate::trial::Quick = crate::trial::Quick::new("steps_in_place");
    let steps: Vec<Option<bool>> = row.iter().map(|t| t.step).collect();
    let mut done = early::Done::default();
    // (Nothing in a compute queue's list changes its place, whichever queue runs it.)
    let ours = row.iter().all(|t| t.kind == DIRECT);
    let moved = if tally.is_none() && ours && !IN_PLACE.on() { early::early(&tapes, &steps, &mut done) } else { Vec::new() };
    for (total, n) in EARLY.iter().zip([done.steps, done.moved]) {
        total.fetch_add(n.into(), Relaxed);
    }
    let tapes: Vec<&[u64]> = tapes.iter().enumerate().map(|(i, &t)| moved.get(i).and_then(|m| m.as_deref()).unwrap_or(t)).collect();
    let side = tally.is_none() && ours && row.iter().map(|t| t.told).sum::<u32>() > 1 && side_by_side();
    // SAFETY: a list this thread has open; tapes closed and not recorded again before the card is done with them, as
    // their owners keep what they name.
    unsafe { play_row(&tapes, side, &on, &mut tally) };
    if let Some(tally) = tally {
        tally.close();
    }
    // SAFETY: the list opened above.
    unsafe { list.Close() }?;
    lease.closed();
    Ok(Joined { list, lease: Some(lease), value: 0 })
}

/// Since the last report, of [`aside`]: rows, the dispatches in them, their stops as recorded, their stops as played.
static ASIDE: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

/// Since the last report, of [`early`]: steps of the layer's in rows of tapes, those played ahead of draws before them.
static EARLY: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// The report's line, a frame.
pub(crate) fn log(frames: f64) {
    let [rows, works, stops, left] = std::array::from_fn(|i| ASIDE[i].swap(0, Relaxed) as f64 / frames);
    if rows > 0.0 {
        tracing::info!("side by side, a frame: {rows:.1} rows of {works:.1} dispatches with {left:.1} stops in place of {stops:.1}");
    }
    let [steps, moved] = std::array::from_fn(|i| EARLY[i].swap(0, Relaxed) as f64 / frames);
    if steps > 0.0 {
        tracing::info!("the layer's steps, a frame: {steps:.1} in the lists of sends, {moved:.1} of them played beside the work ahead of them");
    }
    let [drawing, second] = COUNTS.each_ref().map(|q| q.each_ref().map(|c| c.swap(0, Relaxed) as f64 / frames));
    let [sends, tapes, empty, lists, own, _, ns] = second;
    if sends > 0.0 {
        tracing::info!(
            "the second queue's lists, a frame: {sends:.1} submissions of {tapes:.1} recorded lists ({empty:.1} more empty) played into {lists:.1} \
             of the card's in {:.2} ms; {own:.1} went as lists of their own",
            ns / 1e6,
        );
    }
    let [sends, tapes, empty, lists, own, words, ns] = drawing;
    if sends == 0.0 {
        return;
    }
    let flying: usize = SENT.iter().map(|s| s.lock().unwrap_or_else(|e| e.into_inner()).len()).sum();
    let idle = idle(DIRECT).len() + idle(COMPUTE).len();
    let heaps: usize = VIEWS.iter().map(|v| v.lock().unwrap_or_else(|e| e.into_inner()).heaps.len()).sum();
    tracing::info!(
        "one list a send, a frame: {sends:.1} sends, {tapes:.1} recorded lists ({empty:.1} more empty) played into {lists:.1} of the \
         card's in {:.2} ms ({:.0} KB); {own:.1} went as lists of their own; {flying} the card may still run, {idle} idle, {heaps} heaps of views",
        ns / 1e6,
        words * 8.0 / 1024.0,
    );
}

/// The pictures and buffers a call names, for `crate::frameout`.
#[inline(always)]
fn seen(of: &[*mut c_void]) {
    if crate::frameout::noting() {
        // SAFETY: the caller's own arguments, live as the call is made.
        of.iter().for_each(|&r| unsafe { crate::frameout::resource(r) });
    }
}

/// The pointer in an argument.
fn at<T>(argument: Ref<T>) -> *mut c_void
where
    T: Interface,
{
    argument.as_ref().map_or(std::ptr::null_mut(), Interface::as_raw)
}

fn word(object: *mut c_void) -> u64 {
    object as usize as u64
}

/// A call: passed on where the tape is a list of Direct3D's by now, else kept as `$keep` says.
macro_rules! call {
    ($self:ident, $table:ident.$name:ident($($argument:expr),* $(,)?), |$me:ident| $keep:expr) => {{
        let $me = $self.me();
        if let Some(on) = &$me.through {
            // SAFETY: an open list, the caller's own arguments.
            unsafe { (on.$table.$name)(on.this, $($argument),*) }
        } else {
            $keep;
        }
    }};
}

/// A call no tape keeps: the list is one of Direct3D's from here on.
macro_rules! real {
    ($self:ident, $table:ident.$name:ident($($argument:expr),* $(,)?)) => {{
        let on = $self.real();
        // SAFETY: an open list, the caller's own arguments.
        unsafe { (on.$table.$name)(on.this, $($argument),*) }
    }};
}

impl ID3D12Object_Impl for Tape_Impl {
    fn GetPrivateData(&self, _: *const GUID, _: *mut u32, _: *mut c_void) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn SetPrivateData(&self, _: *const GUID, _: u32, _: *const c_void) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn SetPrivateDataInterface(&self, _: *const GUID, _: Ref<IUnknown>) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn SetName(&self, _: &PCWSTR) -> Result<()> {
        Ok(())
    }
}

impl ID3D12DeviceChild_Impl for Tape_Impl {
    fn GetDevice(&self, riid: *const GUID, device: *mut *mut c_void) -> Result<()> {
        let Some(ours) = &self.me().device else { return Err(E_NOTIMPL.into()) };
        // SAFETY: the caller's own arguments.
        unsafe { ours.query(riid, device) }.ok()
    }
}

impl ID3D12CommandList_Impl for Tape_Impl {
    fn GetType(&self) -> D3D12_COMMAND_LIST_TYPE {
        if self.me().kind == COMPUTE { D3D12_COMMAND_LIST_TYPE_COMPUTE } else { D3D12_COMMAND_LIST_TYPE_DIRECT }
    }
}

// (The arguments of every call below are its caller's, as Direct3D documents them: arrays of the length given.)
#[allow(clippy::too_many_arguments, clippy::not_unsafe_ptr_arg_deref)]
impl ID3D12GraphicsCommandList_Impl for Tape_Impl {
    fn Close(&self) -> Result<()> {
        let me = self.me();
        if !std::mem::take(&mut me.open) {
            return Err(E_FAIL.into());
        }
        let Some(on) = &me.through else { return Ok(()) };
        // SAFETY: our open list.
        let closed = unsafe { (on.l0.Close)(on.this) }.ok();
        if let Some(lease) = &me.lease {
            lease.closed();
        }
        closed
    }
    fn Reset(&self, _: Ref<ID3D12CommandAllocator>, _: Ref<ID3D12PipelineState>) -> Result<()> {
        // (`crate::allocators::open` opens them.)
        Err(E_NOTIMPL.into())
    }
    fn ClearState(&self, pipeline: Ref<ID3D12PipelineState>) {
        real!(self, l0.ClearState(at(pipeline)));
    }
    fn DrawInstanced(&self, vertices: u32, instances: u32, first: u32, first_instance: u32) {
        call!(self, l0.DrawInstanced(vertices, instances, first, first_instance), |me| {
            me.units += units::DRAW;
            me.words.head(op::DRAW, false, vertices);
            me.words.two(instances, first);
            me.words.one(first_instance.into());
        });
    }
    fn DrawIndexedInstanced(&self, indices: u32, instances: u32, first: u32, base: i32, first_instance: u32) {
        call!(self, l0.DrawIndexedInstanced(indices, instances, first, base, first_instance), |me| {
            me.units += units::DRAW;
            me.words.head(op::DRAW_INDEXED, false, indices);
            me.words.two(instances, first);
            me.words.two(base as u32, first_instance);
        });
    }
    fn Dispatch(&self, x: u32, y: u32, z: u32) {
        call!(self, l0.Dispatch(x, y, z), |me| {
            me.units += units::DRAW;
            me.words.head(op::DISPATCH, false, x);
            me.words.two(y, z);
        });
    }
    fn CopyBufferRegion(&self, to: Ref<ID3D12Resource>, to_at: u64, from: Ref<ID3D12Resource>, from_at: u64, bytes: u64) {
        let (to, from) = (at(to), at(from));
        call!(self, l0.CopyBufferRegion(to, to_at, from, from_at, bytes), |me| {
            me.units += units::COPY;
            seen(&[to, from]);
            me.words.head(op::COPY_BUFFER, false, 0);
            me.words.one(word(to));
            me.words.one(to_at);
            me.words.one(word(from));
            me.words.one(from_at);
            me.words.one(bytes);
        });
    }
    fn CopyTextureRegion(&self, to: *const D3D12_TEXTURE_COPY_LOCATION, x: u32, y: u32, z: u32, from: *const D3D12_TEXTURE_COPY_LOCATION, part: *const D3D12_BOX) {
        call!(self, l0.CopyTextureRegion(to, x, y, z, from, part), |me| {
            me.units += units::COPY;
            me.words.head(op::COPY_TEXTURE, !part.is_null(), z);
            me.words.two(x, y);
            // SAFETY: the caller's own arguments: one each, the box where given.
            unsafe {
                seen(&[(*to).pResource.as_ref(), (*from).pResource.as_ref()].map(|r| r.map_or(std::ptr::null_mut(), Interface::as_raw)));
                me.words.copy(to, 1);
                me.words.copy(from, 1);
                me.words.copy(part, usize::from(!part.is_null()));
            }
        });
    }
    fn CopyResource(&self, to: Ref<ID3D12Resource>, from: Ref<ID3D12Resource>) {
        let (to, from) = (at(to), at(from));
        call!(self, l0.CopyResource(to, from), |me| {
            me.units += units::COPY;
            seen(&[to, from]);
            me.words.head(op::COPY_RESOURCE, false, 0);
            me.words.one(word(to));
            me.words.one(word(from));
        });
    }
    fn CopyTiles(&self, tiled: Ref<ID3D12Resource>, start: *const D3D12_TILED_RESOURCE_COORDINATE, size: *const D3D12_TILE_REGION_SIZE, buffer: Ref<ID3D12Resource>, buffer_at: u64, flags: D3D12_TILE_COPY_FLAGS) {
        real!(self, l0.CopyTiles(at(tiled), start, size, at(buffer), buffer_at, flags));
    }
    fn ResolveSubresource(&self, to: Ref<ID3D12Resource>, to_part: u32, from: Ref<ID3D12Resource>, from_part: u32, format: DXGI_FORMAT) {
        let (to, from) = (at(to), at(from));
        call!(self, l0.ResolveSubresource(to, to_part, from, from_part, format), |me| {
            me.units += units::COPY;
            me.words.head(op::RESOLVE, false, format.0 as u32);
            me.words.one(word(to));
            me.words.one(word(from));
            me.words.two(to_part, from_part);
        });
    }
    fn IASetPrimitiveTopology(&self, topology: D3D_PRIMITIVE_TOPOLOGY) {
        call!(self, l0.IASetPrimitiveTopology(topology), |me| me.words.head(op::TOPOLOGY, false, topology.0 as u32));
    }
    fn RSSetViewports(&self, n: u32, viewports: *const D3D12_VIEWPORT) {
        call!(self, l0.RSSetViewports(n, viewports), |me| {
            me.words.head(op::VIEWPORTS, false, n);
            // SAFETY: the caller's own array.
            unsafe { me.words.copy(viewports, n as usize) };
        });
    }
    fn RSSetScissorRects(&self, n: u32, rects: *const RECT) {
        call!(self, l0.RSSetScissorRects(n, rects), |me| {
            me.words.head(op::SCISSORS, false, n);
            // SAFETY: the caller's own array.
            unsafe { me.words.copy(rects, n as usize) };
        });
    }
    fn OMSetBlendFactor(&self, factor: *const f32) {
        call!(self, l0.OMSetBlendFactor(factor), |me| {
            me.words.head(op::BLEND, !factor.is_null(), 0);
            // SAFETY: the caller's own array of four, where given.
            unsafe { me.words.copy(factor, if factor.is_null() { 0 } else { 4 }) };
        });
    }
    fn OMSetStencilRef(&self, value: u32) {
        call!(self, l0.OMSetStencilRef(value), |me| me.words.head(op::STENCIL, false, value));
    }
    fn SetPipelineState(&self, pipeline: Ref<ID3D12PipelineState>) {
        let pipeline = at(pipeline);
        call!(self, l0.SetPipelineState(pipeline), |me| {
            me.pipeline_at = me.words.0.len() + 1;
            me.words.head(op::PIPELINE, false, 0);
            me.words.one(word(pipeline));
        });
    }
    fn ResourceBarrier(&self, n: u32, barriers: *const D3D12_RESOURCE_BARRIER) {
        call!(self, l0.ResourceBarrier(n, barriers), |me| {
            me.units += units::WAIT;
            me.words.head(op::LEGACY, false, n);
            // SAFETY: the caller's own array; the resources in it are borrowed, there and here.
            unsafe { me.words.copy(barriers, n as usize) };
        });
    }
    fn ExecuteBundle(&self, bundle: Ref<ID3D12GraphicsCommandList>) {
        real!(self, l0.ExecuteBundle(at(bundle)));
    }
    fn SetDescriptorHeaps(&self, n: u32, heaps: *const Option<ID3D12DescriptorHeap>) {
        call!(self, l0.SetDescriptorHeaps(n, heaps.cast()), |me| {
            me.words.head(op::HEAPS, false, n);
            // SAFETY: the caller's own array of pointers.
            unsafe { me.words.copy(heaps.cast::<*mut c_void>(), n as usize) };
        });
    }
    fn SetComputeRootSignature(&self, signature: Ref<ID3D12RootSignature>) {
        let signature = at(signature);
        call!(self, l0.SetComputeRootSignature(signature), |me| {
            me.words.head(op::SIGNATURE, false, 0);
            me.words.one(word(signature));
        });
    }
    fn SetGraphicsRootSignature(&self, signature: Ref<ID3D12RootSignature>) {
        let signature = at(signature);
        call!(self, l0.SetGraphicsRootSignature(signature), |me| {
            me.words.head(op::SIGNATURE, true, 0);
            me.words.one(word(signature));
        });
    }
    fn SetComputeRootDescriptorTable(&self, index: u32, table: &D3D12_GPU_DESCRIPTOR_HANDLE) {
        call!(self, l0.SetComputeRootDescriptorTable(index, *table), |me| {
            me.words.head(op::TABLE, false, index);
            me.words.one(table.ptr);
        });
    }
    fn SetGraphicsRootDescriptorTable(&self, index: u32, table: &D3D12_GPU_DESCRIPTOR_HANDLE) {
        call!(self, l0.SetGraphicsRootDescriptorTable(index, *table), |me| {
            me.words.head(op::TABLE, true, index);
            me.words.one(table.ptr);
        });
    }
    fn SetComputeRoot32BitConstant(&self, index: u32, value: u32, place: u32) {
        call!(self, l0.SetComputeRoot32BitConstant(index, value, place), |me| {
            me.words.head(op::CONSTANT, false, index);
            me.words.two(value, place);
        });
    }
    fn SetGraphicsRoot32BitConstant(&self, index: u32, value: u32, place: u32) {
        call!(self, l0.SetGraphicsRoot32BitConstant(index, value, place), |me| {
            me.words.head(op::CONSTANT, true, index);
            me.words.two(value, place);
        });
    }
    fn SetComputeRoot32BitConstants(&self, index: u32, n: u32, values: *const c_void, place: u32) {
        call!(self, l0.SetComputeRoot32BitConstants(index, n, values, place), |me| {
            me.words.head(op::CONSTANTS, false, index);
            me.words.two(n, place);
            // SAFETY: the caller's own array.
            unsafe { me.words.copy(values.cast::<u32>(), n as usize) };
        });
    }
    fn SetGraphicsRoot32BitConstants(&self, index: u32, n: u32, values: *const c_void, place: u32) {
        call!(self, l0.SetGraphicsRoot32BitConstants(index, n, values, place), |me| {
            me.words.head(op::CONSTANTS, true, index);
            me.words.two(n, place);
            // SAFETY: the caller's own array.
            unsafe { me.words.copy(values.cast::<u32>(), n as usize) };
        });
    }
    fn SetComputeRootConstantBufferView(&self, index: u32, address: u64) {
        call!(self, l0.SetComputeRootConstantBufferView(index, address), |me| {
            me.words.head(op::ROOT_CONSTANTS, false, index);
            me.words.one(address);
        });
    }
    fn SetGraphicsRootConstantBufferView(&self, index: u32, address: u64) {
        call!(self, l0.SetGraphicsRootConstantBufferView(index, address), |me| {
            me.words.head(op::ROOT_CONSTANTS, true, index);
            me.words.one(address);
        });
    }
    fn SetComputeRootShaderResourceView(&self, index: u32, address: u64) {
        call!(self, l0.SetComputeRootShaderResourceView(index, address), |me| {
            me.words.head(op::ROOT_READ, false, index);
            me.words.one(address);
        });
    }
    fn SetGraphicsRootShaderResourceView(&self, index: u32, address: u64) {
        call!(self, l0.SetGraphicsRootShaderResourceView(index, address), |me| {
            me.words.head(op::ROOT_READ, true, index);
            me.words.one(address);
        });
    }
    fn SetComputeRootUnorderedAccessView(&self, index: u32, address: u64) {
        call!(self, l0.SetComputeRootUnorderedAccessView(index, address), |me| {
            me.words.head(op::ROOT_WRITE, false, index);
            me.words.one(address);
        });
    }
    fn SetGraphicsRootUnorderedAccessView(&self, index: u32, address: u64) {
        call!(self, l0.SetGraphicsRootUnorderedAccessView(index, address), |me| {
            me.words.head(op::ROOT_WRITE, true, index);
            me.words.one(address);
        });
    }
    fn IASetIndexBuffer(&self, view: *const D3D12_INDEX_BUFFER_VIEW) {
        call!(self, l0.IASetIndexBuffer(view), |me| {
            me.words.head(op::INDEX_BUFFER, !view.is_null(), 0);
            // SAFETY: the caller's own argument, where given.
            unsafe { me.words.copy(view, usize::from(!view.is_null())) };
        });
    }
    fn IASetVertexBuffers(&self, first: u32, n: u32, views: *const D3D12_VERTEX_BUFFER_VIEW) {
        call!(self, l0.IASetVertexBuffers(first, n, views), |me| {
            me.words.head(op::VERTEX_BUFFERS, !views.is_null(), first);
            me.words.one(n.into());
            // SAFETY: the caller's own array, where given.
            unsafe { me.words.copy(views, if views.is_null() { 0 } else { n as usize }) };
        });
    }
    fn SOSetTargets(&self, first: u32, n: u32, views: *const D3D12_STREAM_OUTPUT_BUFFER_VIEW) {
        real!(self, l0.SOSetTargets(first, n, views));
    }
    fn OMSetRenderTargets(&self, n: u32, colours: *const D3D12_CPU_DESCRIPTOR_HANDLE, one_range: BOOL, depth: *const D3D12_CPU_DESCRIPTOR_HANDLE) {
        call!(self, l0.OMSetRenderTargets(n, colours, one_range, depth), |me| {
            me.words.head(op::TARGETS, !depth.is_null(), n);
            for i in 0..n as usize {
                // SAFETY: the caller's own array: of all, or of the first of a range.
                let from = unsafe {
                    if one_range.as_bool() {
                        (*colours).ptr + i * me.device.as_ref().map_or(0, |d| view_step(d, COLOUR))
                    } else {
                        (*colours.add(i)).ptr
                    }
                };
                let kept = me.keep(COLOUR, from);
                me.words.one(kept);
            }
            if !depth.is_null() {
                // SAFETY: the caller's own argument.
                let kept = me.keep(DEPTH, unsafe { (*depth).ptr });
                me.words.one(kept);
            }
        });
    }
    fn ClearDepthStencilView(&self, view: &D3D12_CPU_DESCRIPTOR_HANDLE, flags: D3D12_CLEAR_FLAGS, depth: f32, stencil: u8, n: u32, rects: *const RECT) {
        call!(self, l0.ClearDepthStencilView(*view, flags, depth, stencil, n, rects), |me| {
            me.units += units::COPY;
            let kept = me.keep(DEPTH, view.ptr);
            me.words.head(op::CLEAR_DEPTH, false, flags.0 as u32);
            me.words.one(kept);
            me.words.two(depth.to_bits(), stencil.into());
            me.words.one(n.into());
            // SAFETY: the caller's own array.
            unsafe { me.words.copy(rects, n as usize) };
        });
    }
    fn ClearRenderTargetView(&self, view: &D3D12_CPU_DESCRIPTOR_HANDLE, colour: *const f32, n: u32, rects: *const RECT) {
        call!(self, l0.ClearRenderTargetView(*view, colour, n, rects), |me| {
            me.units += units::COPY;
            let kept = me.keep(COLOUR, view.ptr);
            me.words.head(op::CLEAR_COLOUR, false, n);
            me.words.one(kept);
            // SAFETY: the caller's own arrays, the colour's of four.
            unsafe {
                me.words.copy(colour, 4);
                me.words.copy(rects, n as usize);
            }
        });
    }
    fn ClearUnorderedAccessViewUint(&self, table: &D3D12_GPU_DESCRIPTOR_HANDLE, view: &D3D12_CPU_DESCRIPTOR_HANDLE, resource: Ref<ID3D12Resource>, values: *const u32, n: u32, rects: *const RECT) {
        real!(self, l0.ClearUnorderedAccessViewUint(*table, *view, at(resource), values, n, rects));
    }
    fn ClearUnorderedAccessViewFloat(&self, table: &D3D12_GPU_DESCRIPTOR_HANDLE, view: &D3D12_CPU_DESCRIPTOR_HANDLE, resource: Ref<ID3D12Resource>, values: *const f32, n: u32, rects: *const RECT) {
        real!(self, l0.ClearUnorderedAccessViewFloat(*table, *view, at(resource), values, n, rects));
    }
    fn DiscardResource(&self, resource: Ref<ID3D12Resource>, region: *const D3D12_DISCARD_REGION) {
        real!(self, l0.DiscardResource(at(resource), region));
    }
    fn BeginQuery(&self, heap: Ref<ID3D12QueryHeap>, kind: D3D12_QUERY_TYPE, index: u32) {
        let heap = at(heap);
        call!(self, l0.BeginQuery(heap, kind, index), |me| {
            me.units += units::WAIT;
            me.words.head(op::BEGIN_QUERY, false, kind.0 as u32);
            me.words.one(word(heap));
            me.words.one(index.into());
        });
    }
    fn EndQuery(&self, heap: Ref<ID3D12QueryHeap>, kind: D3D12_QUERY_TYPE, index: u32) {
        let heap = at(heap);
        call!(self, l0.EndQuery(heap, kind, index), |me| {
            me.units += units::WAIT;
            me.words.head(op::END_QUERY, false, kind.0 as u32);
            me.words.one(word(heap));
            me.words.one(index.into());
        });
    }
    fn ResolveQueryData(&self, heap: Ref<ID3D12QueryHeap>, kind: D3D12_QUERY_TYPE, first: u32, n: u32, to: Ref<ID3D12Resource>, place: u64) {
        let (heap, to) = (at(heap), at(to));
        call!(self, l0.ResolveQueryData(heap, kind, first, n, to, place), |me| {
            me.units += units::COPY;
            me.words.head(op::RESOLVE_QUERY, false, kind.0 as u32);
            me.words.one(word(heap));
            me.words.one(word(to));
            me.words.one(place);
            me.words.two(first, n);
        });
    }
    fn SetPredication(&self, buffer: Ref<ID3D12Resource>, place: u64, operation: D3D12_PREDICATION_OP) {
        real!(self, l0.SetPredication(at(buffer), place, operation));
    }
    fn SetMarker(&self, metadata: u32, data: *const c_void, bytes: u32) {
        call!(self, l0.SetMarker(metadata, data, bytes), |me| {
            me.words.head(op::MARKER, !data.is_null(), metadata);
            me.words.one(bytes.into());
            // SAFETY: the caller's own bytes, where given.
            unsafe { me.words.copy(data.cast::<u8>(), if data.is_null() { 0 } else { bytes as usize }) };
        });
    }
    fn BeginEvent(&self, metadata: u32, data: *const c_void, bytes: u32) {
        call!(self, l0.BeginEvent(metadata, data, bytes), |me| {
            me.words.head(op::BEGIN_EVENT, !data.is_null(), metadata);
            me.words.one(bytes.into());
            // SAFETY: the caller's own bytes, where given.
            unsafe { me.words.copy(data.cast::<u8>(), if data.is_null() { 0 } else { bytes as usize }) };
        });
    }
    fn EndEvent(&self) {
        call!(self, l0.EndEvent(), |me| me.words.head(op::END_EVENT, false, 0));
    }
    fn ExecuteIndirect(&self, signature: Ref<ID3D12CommandSignature>, most: u32, arguments: Ref<ID3D12Resource>, place: u64, count: Ref<ID3D12Resource>, count_place: u64) {
        let (signature, arguments, count) = (at(signature), at(arguments), at(count));
        call!(self, l0.ExecuteIndirect(signature, most, arguments, place, count, count_place), |me| {
            me.units += units::MESH;
            me.words.head(op::INDIRECT, false, most);
            me.words.one(word(signature));
            me.words.one(word(arguments));
            me.words.one(place);
            me.words.one(word(count));
            me.words.one(count_place);
        });
    }
}

#[allow(clippy::too_many_arguments, clippy::not_unsafe_ptr_arg_deref)]
impl ID3D12GraphicsCommandList1_Impl for Tape_Impl {
    fn AtomicCopyBufferUINT(&self, to: Ref<ID3D12Resource>, to_at: u64, from: Ref<ID3D12Resource>, from_at: u64, n: u32, resources: *const Option<ID3D12Resource>, ranges: *const D3D12_SUBRESOURCE_RANGE_UINT64) {
        real!(self, l1.AtomicCopyBufferUINT(at(to), to_at, at(from), from_at, n, resources.cast(), ranges));
    }
    fn AtomicCopyBufferUINT64(&self, to: Ref<ID3D12Resource>, to_at: u64, from: Ref<ID3D12Resource>, from_at: u64, n: u32, resources: *const Option<ID3D12Resource>, ranges: *const D3D12_SUBRESOURCE_RANGE_UINT64) {
        real!(self, l1.AtomicCopyBufferUINT64(at(to), to_at, at(from), from_at, n, resources.cast(), ranges));
    }
    fn OMSetDepthBounds(&self, low: f32, high: f32) {
        call!(self, l1.OMSetDepthBounds(low, high), |me| {
            me.words.head(op::DEPTH_BOUNDS, false, low.to_bits());
            me.words.one(high.to_bits().into());
        });
    }
    fn SetSamplePositions(&self, samples: u32, pixels: u32, positions: *const D3D12_SAMPLE_POSITION) {
        real!(self, l1.SetSamplePositions(samples, pixels, positions));
    }
    fn ResolveSubresourceRegion(&self, to: Ref<ID3D12Resource>, to_part: u32, x: u32, y: u32, from: Ref<ID3D12Resource>, from_part: u32, part: *const RECT, format: DXGI_FORMAT, mode: D3D12_RESOLVE_MODE) {
        let (to, from) = (at(to), at(from));
        call!(self, l1.ResolveSubresourceRegion(to, to_part, x, y, from, from_part, part, format, mode), |me| {
            me.units += units::COPY;
            me.words.head(op::RESOLVE_REGION, !part.is_null(), format.0 as u32);
            me.words.one(word(to));
            me.words.one(word(from));
            me.words.two(to_part, from_part);
            me.words.two(x, y);
            me.words.one((mode.0 as u32).into());
            // SAFETY: the caller's own argument, where given.
            unsafe { me.words.copy(part, usize::from(!part.is_null())) };
        });
    }
    fn SetViewInstanceMask(&self, mask: u32) {
        real!(self, l1.SetViewInstanceMask(mask));
    }
}

#[allow(clippy::not_unsafe_ptr_arg_deref)]
impl ID3D12GraphicsCommandList2_Impl for Tape_Impl {
    fn WriteBufferImmediate(&self, n: u32, values: *const D3D12_WRITEBUFFERIMMEDIATE_PARAMETER, modes: *const D3D12_WRITEBUFFERIMMEDIATE_MODE) {
        call!(self, l2.WriteBufferImmediate(n, values, modes), |me| {
            me.units += units::WAIT;
            me.words.head(op::IMMEDIATE, !modes.is_null(), n);
            // SAFETY: the caller's own arrays, the second where given.
            unsafe {
                me.words.copy(values, n as usize);
                me.words.copy(modes, if modes.is_null() { 0 } else { n as usize });
            }
        });
    }
}

impl ID3D12GraphicsCommandList3_Impl for Tape_Impl {
    fn SetProtectedResourceSession(&self, session: Ref<ID3D12ProtectedResourceSession>) {
        let on = self.real();
        // SAFETY: an open list, the caller's own argument.
        unsafe { (on.l4.base__.SetProtectedResourceSession)(on.this, at(session)) }
    }
}

#[allow(clippy::not_unsafe_ptr_arg_deref)]
impl ID3D12GraphicsCommandList4_Impl for Tape_Impl {
    fn BeginRenderPass(&self, n: u32, targets: *const D3D12_RENDER_PASS_RENDER_TARGET_DESC, depth: *const D3D12_RENDER_PASS_DEPTH_STENCIL_DESC, flags: D3D12_RENDER_PASS_FLAGS) {
        real!(self, l4.BeginRenderPass(n, targets, depth, flags));
    }
    fn EndRenderPass(&self) {
        real!(self, l4.EndRenderPass());
    }
    fn InitializeMetaCommand(&self, command: Ref<ID3D12MetaCommand>, data: *const c_void, bytes: usize) {
        real!(self, l4.InitializeMetaCommand(at(command), data, bytes));
    }
    fn ExecuteMetaCommand(&self, command: Ref<ID3D12MetaCommand>, data: *const c_void, bytes: usize) {
        real!(self, l4.ExecuteMetaCommand(at(command), data, bytes));
    }
    fn BuildRaytracingAccelerationStructure(&self, desc: *const D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC, n: u32, infos: *const D3D12_RAYTRACING_ACCELERATION_STRUCTURE_POSTBUILD_INFO_DESC) {
        real!(self, l4.BuildRaytracingAccelerationStructure(desc, n, infos));
    }
    fn EmitRaytracingAccelerationStructurePostbuildInfo(&self, desc: *const D3D12_RAYTRACING_ACCELERATION_STRUCTURE_POSTBUILD_INFO_DESC, n: u32, structures: *const u64) {
        real!(self, l4.EmitRaytracingAccelerationStructurePostbuildInfo(desc, n, structures));
    }
    fn CopyRaytracingAccelerationStructure(&self, to: u64, from: u64, mode: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_COPY_MODE) {
        real!(self, l4.CopyRaytracingAccelerationStructure(to, from, mode));
    }
    fn SetPipelineState1(&self, state: Ref<ID3D12StateObject>) {
        real!(self, l4.SetPipelineState1(at(state)));
    }
    fn DispatchRays(&self, desc: *const D3D12_DISPATCH_RAYS_DESC) {
        real!(self, l4.DispatchRays(desc));
    }
}

#[allow(clippy::not_unsafe_ptr_arg_deref)]
impl ID3D12GraphicsCommandList5_Impl for Tape_Impl {
    fn RSSetShadingRate(&self, rate: D3D12_SHADING_RATE, combiners: *const D3D12_SHADING_RATE_COMBINER) {
        call!(self, l5.RSSetShadingRate(rate, combiners), |me| {
            me.words.head(op::RATE, !combiners.is_null(), rate.0 as u32);
            // SAFETY: the caller's own array of two, where given.
            unsafe { me.words.copy(combiners, if combiners.is_null() { 0 } else { 2 }) };
        });
    }
    fn RSSetShadingRateImage(&self, image: Ref<ID3D12Resource>) {
        // (None of the layer's recorders sets one; "none" has no other way to be said than a null pointer.)
        real!(self, l5.RSSetShadingRateImage(at(image)));
    }
}

impl ID3D12GraphicsCommandList6_Impl for Tape_Impl {
    fn DispatchMesh(&self, x: u32, y: u32, z: u32) {
        call!(self, l6.DispatchMesh(x, y, z), |me| {
            me.units += units::MESH;
            me.words.head(op::MESH, false, x);
            me.words.two(y, z);
        });
    }
}

#[allow(clippy::not_unsafe_ptr_arg_deref)]
impl ID3D12GraphicsCommandList7_Impl for Tape_Impl {
    fn Barrier(&self, n: u32, groups: *const D3D12_BARRIER_GROUP) {
        call!(self, l7.Barrier(n, groups), |me| {
            me.units += units::WAIT;
            me.words.head(op::BARRIER, false, n);
            for i in 0..n as usize {
                // SAFETY: the caller's own array of groups, each with an array of its own, wherever its type puts it.
                unsafe {
                    let group = &*groups.add(i);
                    me.words.two(group.Type.0 as u32, group.NumBarriers);
                    let from = group.Anonymous.pGlobalBarriers.cast::<u8>();
                    if crate::frameout::noting() {
                        for i in 0..group.NumBarriers as usize {
                            let of = match group.Type {
                                D3D12_BARRIER_TYPE_TEXTURE => (*group.Anonymous.pTextureBarriers.add(i)).pResource.as_ref(),
                                D3D12_BARRIER_TYPE_BUFFER => (*group.Anonymous.pBufferBarriers.add(i)).pResource.as_ref(),
                                _ => None,
                            };
                            seen(&[of.map_or(std::ptr::null_mut(), Interface::as_raw)]);
                        }
                    }
                    me.words.copy(from, group.NumBarriers as usize * barrier_size(group.Type));
                }
            }
        });
    }
}

#[cfg(test)]
#[path = "onelist_test.rs"]
mod tests;
