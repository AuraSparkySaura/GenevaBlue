//! geneva (24 Dec 2026): command allocators grown before the title needs them (`allocators_ahead`).
//!
//! The driver of the Arc 140T (32.0.101.9261) gives an allocator its memory in pieces: 28 or 4 KiB of the draws' own
//! numbers, then 32 or 56, then 64 at a time, and as much again for the commands. It takes a new piece when a list
//! first needs one and keeps it over the allocator's resets: a list recorded again writes to the very same addresses.
//! Of the 22 losses of the card with a fault address in the driver's own range, the draws the card was in stand a few
//! draws past where such a piece begins (245 to 252 and 499 to 500 where the pieces begin at 240 and 496 of 256 bytes),
//! whatever the length the lists were cut at: the piece was not there yet. They came at once when all lists grew
//! longer together, and every forty minutes with short lists.
//!
//! So each allocator is grown once by a list as long as any the layer records ([`GROW`], [`super::super::list`]'s
//! `Length`), which the card runs on a queue of its own, and only then given to the title's lists. A stock is made
//! while the title loads; a thread keeps some ahead of what is taken.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::Interface;

use super::{ALIVE, ALL, COMPUTE, COPY, COUNTS, DIRECT, FREE, LEVELS, LEVELS_MOST, LONG, Pooled, State, type_of};

/// What the growing list holds: mesh draws, vertex draws, dispatches, clears, copies. The mesh draws alone take 109 KiB
/// of commands and 128 KiB of numbers (two stages of 256 bytes); the rest is for the memory only their kind takes.
const GROW: [u32; 5] = [256, 64, 48, 24, 24];
/// The same for a compute list (dispatches, copies) and a copy list.
const GROW_COMPUTE: [u32; 2] = [384, 48];
const GROW_COPY: u32 = 96;
/// Kept free ahead of what is taken, by kind; and grown at a time.
const LOW: [usize; ALL] = [64, 4, 24, 16, 12];
const AT_A_TIME: usize = 16;
/// The first stock for the lists of copies into textures ([`LEVELS`]), and how many more are grown at a time: the card
/// runs what they are grown with beside the title's frames.
const LEVELS_STOCK: usize = 32;
const LEVELS_AT_A_TIME: usize = 4;
/// The first stock for the long lists (2.1 MB each): 21 may be on their way and 12 idle in a full street, and [`LOW`] are
/// kept free ahead of them.
const LONG_STOCK: usize = 56;
/// And for the lists of the second queue.
const COMPUTE_STOCK: usize = 96;

/// What [`GROW`] is taken times for `kind`: the longest joined list, in lists of the common length.
fn times(kind: usize) -> u32 {
    if kind == LONG { crate::onelist::longest().div_ceil(crate::onelist::COMMON) } else { 1 }
}

/// How many are made at the start (`allocators_ahead`; none ahead when not set).
fn asked() -> usize {
    static ASKED: OnceLock<usize> = OnceLock::new();
    *ASKED.get_or_init(|| larp_core::config::active().allocators_ahead.unwrap_or(0) as usize)
}

/// The thread makes them: a list that finds none free waits for it.
static WORKS: AtomicBool = AtomicBool::new(false);
/// One was given to [`FREE`]; one is wanted.
static GROWN: Condvar = Condvar::new();
static WANTED: Condvar = Condvar::new();
static WAITS: AtomicU64 = AtomicU64::new(0);
static UNGROWN: AtomicU64 = AtomicU64::new(0);

/// An allocator of `kind` from [`FREE`], waiting for one where they are grown ahead; none where one is to be made as it is.
pub(super) fn take(kind: usize) -> Option<Arc<Pooled>> {
    let mut free = FREE.lock().unwrap_or_else(|e| e.into_inner());
    if !WORKS.load(Relaxed) {
        return free[kind].pop();
    }
    if free[kind].len() <= LOW[kind] {
        WANTED.notify_one();
    }
    if let Some(p) = free[kind].pop() {
        return Some(p);
    }
    WAITS.fetch_add(1, Relaxed);
    let until = Instant::now() + Duration::from_secs(3);
    loop {
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() || !WORKS.load(Relaxed) {
            if UNGROWN.fetch_add(1, Relaxed) == 0 {
                tracing::warn!(kind, "command allocators: none grown ahead in time, one is made as it is");
            }
            return None;
        }
        WANTED.notify_one();
        (free, _) = GROWN.wait_timeout(free, left.min(Duration::from_millis(50))).unwrap_or_else(|e| e.into_inner());
        if let Some(p) = free[kind].pop() {
            return Some(p);
        }
    }
}

/// For the report: allocators waited for, and those made ungrown for want of one.
pub(super) fn counts() -> [u64; 2] {
    [WAITS.load(Relaxed), UNGROWN.load(Relaxed)]
}

/// Starts the thread that grows them, where asked for.
pub(crate) fn start(device: &ID3D12Device) {
    if asked() == 0 || WORKS.swap(true, Relaxed) {
        return;
    }
    let device = device.clone();
    let run = move || {
        /// However it ends, nobody waits for it any more.
        struct Over;
        impl Drop for Over {
            fn drop(&mut self) {
                WORKS.store(false, Relaxed);
                GROWN.notify_all();
            }
        }
        let _over = Over;
        if let Err(e) = keep_ahead(&device) {
            tracing::warn!(error = %e, "command allocators: growing them ahead ended");
        }
    };
    if let Err(e) = std::thread::Builder::new().name("larp-allocators".into()).spawn(run) {
        WORKS.store(false, Relaxed);
        tracing::warn!(error = %e, "command allocators: no thread to grow them ahead");
    }
}

fn keep_ahead(device: &ID3D12Device) -> windows::core::Result<()> {
    let begun = Instant::now();
    let mut kinds = vec![DIRECT, COPY, LEVELS];
    if crate::queues::true_compute() {
        kinds.push(COMPUTE);
    }
    if times(LONG) > 1 {
        kinds.push(LONG);
    }
    let mut growers = Vec::new();
    for kind in kinds {
        growers.push(Grower::new(device, kind)?);
    }
    // (A few of each first: the title's first lists wait for them.)
    let mut stock = [0usize; ALL];
    let mut told = false;
    loop {
        let mut made = false;
        for grower in &mut growers {
            let kind = grower.kind;
            let first = match kind {
                DIRECT => asked(),
                COPY => LOW[COPY] * 2,
                LONG => LONG_STOCK,
                LEVELS => LEVELS_STOCK,
                _ => COMPUTE_STOCK,
            };
            let free = FREE.lock().unwrap_or_else(|e| e.into_inner())[kind].len();
            if stock[kind] >= first && free > LOW[kind] {
                continue;
            }
            let at_a_time = if kind == LEVELS { LEVELS_AT_A_TIME } else { AT_A_TIME };
            let grown = grower.grow(at_a_time)?;
            stock[kind] += grown.len();
            made = true;
            if told && (stock[kind] % 128 < AT_A_TIME || kind == LEVELS && stock[kind] % 16 == 0) {
                let [waits, ungrown] = counts();
                tracing::info!(kind, stock = stock[kind], waits, ungrown, "command allocators: more grown ahead");
            }
            let mut free = FREE.lock().unwrap_or_else(|e| e.into_inner());
            // (Under those used before: these are the last taken.)
            free[kind].splice(0..0, grown);
            GROWN.notify_all();
        }
        if made {
            continue;
        }
        if !told {
            told = true;
            tracing::info!(
                "command allocators grown ahead: {} direct, {} copy, {} compute, {} for copies into textures, {} for lists {} times as long, in {:.1} s (allocators_ahead)",
                stock[DIRECT],
                stock[COPY],
                stock[COMPUTE],
                stock[LEVELS],
                stock[LONG],
                times(LONG),
                begun.elapsed().as_secs_f64()
            );
        }
        let free = FREE.lock().unwrap_or_else(|e| e.into_inner());
        if growers.iter().all(|g| free[g.kind].len() > LOW[g.kind]) {
            drop(WANTED.wait_timeout(free, Duration::from_millis(500)).unwrap_or_else(|e| e.into_inner()));
        }
    }
}

/// The driver's list, queue and programs that grow allocators of one kind.
struct Grower {
    kind: usize,
    times: u32,
    device: ID3D12Device,
    queue: ID3D12CommandQueue,
    fence: ID3D12Fence,
    sent: u64,
    list: ID3D12GraphicsCommandList6,
    root: ID3D12RootSignature,
    compute: ID3D12PipelineState,
    drawn: Option<Drawn>,
    from: ID3D12Resource,
    to: ID3D12Resource,
    /// For [`LEVELS`]: a texture that is copied into, and one that is copied from ([`LEVELS_SLICES`]).
    levels: Option<[ID3D12Resource; 2]>,
}

/// The slices and levels of the textures that the lists of copies are grown with: 64 by 64 pixels, so that every copy of
/// a list is into another place, as the title's are.
const LEVELS_SLICES: u16 = 64;
const LEVELS_MIPS: u16 = 5;

/// What the draws and clears of a direct list need.
struct Drawn {
    mesh: ID3D12PipelineState,
    vertex: ID3D12PipelineState,
    views: ID3D12DescriptorHeap,
    _target: ID3D12Resource,
}

/// A program of a pipeline.
fn code(bytes: &[u8]) -> D3D12_SHADER_BYTECODE {
    D3D12_SHADER_BYTECODE { pShaderBytecode: bytes.as_ptr().cast(), BytecodeLength: bytes.len() }
}

static CS: &[u8] = include_bytes!("ahead.compute.dxil");
static MS: &[u8] = include_bytes!("ahead.mesh.dxil");
static VS: &[u8] = include_bytes!("ahead.vertex.dxil");
static PS: &[u8] = include_bytes!("ahead.pixel.dxil");
const SIDE: u32 = 16;

/// A stream subobject: its type, then its description, pointer-aligned.
#[repr(C, align(8))]
struct Sub<T>(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE, T);

/// A pipeline of our pixel program behind `first`, a mesh or vertex program.
fn draw_pipeline(
    device: &ID3D12Device,
    root: &ID3D12RootSignature,
    stage: D3D12_PIPELINE_STATE_SUBOBJECT_TYPE,
    first: &[u8],
) -> windows::core::Result<ID3D12PipelineState> {
    #[repr(C)]
    struct Stream {
        root: Sub<*mut std::ffi::c_void>,
        first: Sub<D3D12_SHADER_BYTECODE>,
        pixel: Sub<D3D12_SHADER_BYTECODE>,
        raster: Sub<D3D12_RASTERIZER_DESC>,
        depth: Sub<D3D12_DEPTH_STENCIL_DESC>,
        targets: Sub<D3D12_RT_FORMAT_ARRAY>,
        topology: Sub<D3D12_PRIMITIVE_TOPOLOGY_TYPE>,
    }
    let mut targets = D3D12_RT_FORMAT_ARRAY { NumRenderTargets: 1, ..Default::default() };
    targets.RTFormats[0] = DXGI_FORMAT_R8G8B8A8_UNORM;
    let raster = D3D12_RASTERIZER_DESC {
        FillMode: D3D12_FILL_MODE_SOLID,
        CullMode: D3D12_CULL_MODE_NONE,
        DepthClipEnable: true.into(),
        ..Default::default()
    };
    let mut stream = Stream {
        root: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_ROOT_SIGNATURE, root.as_raw()),
        first: Sub(stage, code(first)),
        pixel: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PS, code(PS)),
        raster: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_RASTERIZER, raster),
        depth: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_DEPTH_STENCIL, D3D12_DEPTH_STENCIL_DESC::default()),
        targets: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_RENDER_TARGET_FORMATS, targets),
        topology: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PRIMITIVE_TOPOLOGY, D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE),
    };
    let desc = D3D12_PIPELINE_STATE_STREAM_DESC {
        SizeInBytes: size_of::<Stream>(),
        pPipelineStateSubobjectStream: (&raw mut stream).cast(),
    };
    // SAFETY: the stream holds whole subobjects pointing at live data.
    unsafe { device.cast::<ID3D12Device2>()?.CreatePipelineState(&desc) }
}

impl Grower {
    fn new(device: &ID3D12Device, kind: usize) -> windows::core::Result<Grower> {
        let missing = || windows::core::Error::from(windows::Win32::Foundation::E_POINTER);
        // SAFETY: plain object creation; every description lives over its call.
        unsafe {
            let params = [
                D3D12_ROOT_PARAMETER {
                    ParameterType: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
                    Anonymous: D3D12_ROOT_PARAMETER_0 {
                        Constants: D3D12_ROOT_CONSTANTS { ShaderRegister: 0, RegisterSpace: 0, Num32BitValues: 60 },
                    },
                    ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
                },
                D3D12_ROOT_PARAMETER {
                    ParameterType: D3D12_ROOT_PARAMETER_TYPE_UAV,
                    Anonymous: D3D12_ROOT_PARAMETER_0 { Descriptor: D3D12_ROOT_DESCRIPTOR { ShaderRegister: 0, RegisterSpace: 0 } },
                    ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
                },
            ];
            let desc = D3D12_ROOT_SIGNATURE_DESC { NumParameters: 2, pParameters: params.as_ptr(), ..Default::default() };
            let mut blob: Option<ID3DBlob> = None;
            D3D12SerializeRootSignature(&desc, D3D_ROOT_SIGNATURE_VERSION_1, &mut blob, None)?;
            let blob = blob.ok_or_else(missing)?;
            let root: ID3D12RootSignature =
                device.CreateRootSignature(0, std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize()))?;
            let compute = device.CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(&root),
                CS: code(CS),
                ..Default::default()
            })?;
            let made = |desc: &D3D12_RESOURCE_DESC, state| {
                let mut made: Option<ID3D12Resource> = None;
                let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
                device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, desc, state, None, &mut made)?;
                made.ok_or_else(missing)
            };
            let buffer = D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                Width: 65536,
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
                ..Default::default()
            };
            let drawn = if matches!(kind, DIRECT | LONG) {
                let target = made(
                    &D3D12_RESOURCE_DESC {
                        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                        Width: u64::from(SIDE),
                        Height: SIDE,
                        DepthOrArraySize: 1,
                        MipLevels: 1,
                        Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                        Flags: D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
                        ..Default::default()
                    },
                    D3D12_RESOURCE_STATE_RENDER_TARGET,
                )?;
                let views: ID3D12DescriptorHeap = device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV,
                    NumDescriptors: 1,
                    ..Default::default()
                })?;
                device.CreateRenderTargetView(&target, None, views.GetCPUDescriptorHandleForHeapStart());
                Some(Drawn {
                    mesh: draw_pipeline(device, &root, D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_MS, MS)?,
                    vertex: draw_pipeline(device, &root, D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_VS, VS)?,
                    views,
                    _target: target,
                })
            } else {
                None
            };
            let levels = if kind == LEVELS {
                let of = |state| {
                    made(
                        &D3D12_RESOURCE_DESC {
                            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                            Width: 64,
                            Height: 64,
                            DepthOrArraySize: LEVELS_SLICES,
                            MipLevels: LEVELS_MIPS,
                            Format: DXGI_FORMAT_BC7_UNORM,
                            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                            ..Default::default()
                        },
                        state,
                    )
                };
                Some([of(D3D12_RESOURCE_STATE_COPY_DEST)?, of(D3D12_RESOURCE_STATE_COPY_SOURCE)?])
            } else {
                None
            };
            let list: ID3D12GraphicsCommandList6 =
                device.cast::<ID3D12Device4>()?.CreateCommandList1(0, type_of(kind), D3D12_COMMAND_LIST_FLAG_NONE)?;
            Ok(Grower {
                kind,
                times: times(kind),
                queue: device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: type_of(kind), ..Default::default() })?,
                fence: device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?,
                sent: 0,
                list,
                root,
                compute,
                drawn,
                from: made(&buffer, D3D12_RESOURCE_STATE_COMMON)?,
                to: made(&buffer, D3D12_RESOURCE_STATE_COMMON)?,
                levels,
                device: device.clone(),
            })
        }
    }

    /// `count` allocators, each grown by a full list the card has run, and reset.
    fn grow(&mut self, count: usize) -> windows::core::Result<Vec<Arc<Pooled>>> {
        let mut made: Vec<ID3D12CommandAllocator> = Vec::with_capacity(count);
        // SAFETY: a list and objects of our own; an allocator is let go or reset only once the card is done with its list.
        unsafe {
            for _ in 0..count {
                let allocator: ID3D12CommandAllocator = self.device.CreateCommandAllocator(type_of(self.kind))?;
                self.list.Reset(&allocator, None)?;
                self.fill();
                self.list.Close()?;
                self.queue.ExecuteCommandLists(&[Some(self.list.cast()?)]);
                made.push(allocator);
            }
            self.sent += 1;
            self.queue.Signal(&self.fence, self.sent)?;
            // (No event: the call returns once the fence is there, or at a lost device, which gives it its last value.)
            if let Err(e) = self.fence.SetEventOnCompletion(self.sent, windows::Win32::Foundation::HANDLE::default()) {
                std::mem::forget(made);
                return Err(e);
            }
            if let Err(e) = self.device.GetDeviceRemovedReason() {
                std::mem::forget(made);
                return Err(e);
            }
            for allocator in &made {
                allocator.Reset()?;
            }
        }
        crate::made::at("command allocator grown ahead", 0);
        COUNTS[ALIVE].fetch_add(count as u64, Relaxed);
        let state = || Mutex::new(State::default());
        Ok(made.into_iter().map(|allocator| Arc::new(Pooled { allocator, kind: self.kind, state: state() })).collect())
    }

    /// Draws by the mesh program and by the vertex program, everything else set.
    unsafe fn draws(&self, drawn: &Drawn, [mesh, vertex]: [u32; 2]) {
        let l = &self.list;
        // SAFETY: `list` is recording; the objects live as long as it.
        unsafe {
            let at = self.to.GetGPUVirtualAddress();
            for (pipeline, count, mesh) in [(&drawn.mesh, mesh, true), (&drawn.vertex, vertex, false)] {
                l.SetPipelineState(pipeline);
                for i in 0..count {
                    l.SetGraphicsRoot32BitConstants(0, 60, [i; 60].as_ptr().cast(), 0);
                    l.SetGraphicsRootUnorderedAccessView(1, at);
                    if mesh { l.DispatchMesh(1, 1, 1) } else { l.DrawInstanced(3, 1, 0, 0) }
                }
            }
        }
    }

    /// Copies for a list of [`LEVELS_MOST`] and an eighth more, half of them out of a buffer and half out of a texture (they
    /// take the same memory), and a change of state for every fourth.
    unsafe fn copy_levels(&self, [into, other]: &[ID3D12Resource; 2]) {
        use std::mem::transmute_copy;
        let l = &self.list;
        let place = |texture: &ID3D12Resource, i: usize| D3D12_TEXTURE_COPY_LOCATION {
            // SAFETY: lent for the call: the location is dropped with no release.
            pResource: unsafe { transmute_copy(texture) },
            Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: (i % (usize::from(LEVELS_SLICES) * usize::from(LEVELS_MIPS))) as u32 },
        };
        let turn = |before, after| D3D12_RESOURCE_BARRIER {
            Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
            Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
            Anonymous: D3D12_RESOURCE_BARRIER_0 {
                Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                    // SAFETY: as above.
                    pResource: unsafe { transmute_copy(into) },
                    Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                    StateBefore: before,
                    StateAfter: after,
                }),
            },
        };
        let (written, read) = (D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COPY_SOURCE);
        // SAFETY: `list` is recording; the objects live as long as it; every footprint lies in the buffer (level 0 of 64 by
        // 64 pixels: 16 rows of blocks, 256 bytes each).
        unsafe {
            for i in 0..LEVELS_MOST * 9 / 16 {
                let side = 64u32 >> (i % usize::from(LEVELS_MIPS));
                let from = D3D12_TEXTURE_COPY_LOCATION {
                    pResource: transmute_copy(&self.from),
                    Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                    Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                        PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                            Offset: (i % 64) as u64 * 512,
                            Footprint: D3D12_SUBRESOURCE_FOOTPRINT { Format: DXGI_FORMAT_BC7_UNORM, Width: side, Height: side, Depth: 1, RowPitch: 256 },
                        },
                    },
                };
                l.CopyTextureRegion(&place(into, i), 0, 0, 0, &from, None);
                l.CopyTextureRegion(&place(into, i), 0, 0, 0, &place(other, i), None);
                if i % 4 == 0 {
                    l.ResourceBarrier(&[turn(written, read)]);
                    l.ResourceBarrier(&[turn(read, written)]);
                }
            }
        }
    }

    /// The longest list the layer records, of small work: a triangle over 16 by 16 pixels, dispatches of one thread.
    unsafe fn fill(&self) {
        let l = &self.list;
        let numbers = |i: u32| [i; 60];
        // SAFETY: `list` is recording; the objects live as long as it.
        unsafe {
            let at = self.to.GetGPUVirtualAddress();
            let copies = |n: u32| (0..n).for_each(|i| l.CopyBufferRegion(&self.to, u64::from(i % 256) * 256, &self.from, 0, 256));
            let dispatches = |n: u32| {
                l.SetComputeRootSignature(&self.root);
                l.SetPipelineState(&self.compute);
                for i in 0..n {
                    l.SetComputeRoot32BitConstants(0, 60, numbers(i).as_ptr().cast(), 0);
                    l.SetComputeRootUnorderedAccessView(1, at);
                    l.Dispatch(1, 1, 1);
                }
            };
            let grow = GROW.map(|n| n * self.times);
            match (self.kind, &self.drawn) {
                (DIRECT | LONG, Some(drawn)) => {
                    let view = drawn.views.GetCPUDescriptorHandleForHeapStart();
                    l.SetGraphicsRootSignature(&self.root);
                    l.OMSetRenderTargets(1, Some(&view), false, None);
                    let side = SIDE as f32;
                    l.RSSetViewports(&[D3D12_VIEWPORT { Width: side, Height: side, MaxDepth: 1.0, ..Default::default() }]);
                    l.RSSetScissorRects(&[RECT { left: 0, top: 0, right: SIDE as i32, bottom: SIDE as i32 }]);
                    l.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
                    self.draws(drawn, [grow[0], grow[1]]);
                    (0..grow[3]).for_each(|_| l.ClearRenderTargetView(view, &[0.0; 4], None));
                    dispatches(grow[2]);
                    copies(grow[4]);
                }
                (COPY, _) => copies(GROW_COPY),
                (LEVELS, _) => self.levels.iter().for_each(|both| self.copy_levels(both)),
                _ => {
                    dispatches(GROW_COMPUTE[0]);
                    copies(GROW_COMPUTE[1]);
                }
            }
        }
    }
}

#[cfg(test)]
#[test]
#[ignore = "needs the card"]
fn allocators_are_grown_ahead() {
    let mut device: Option<ID3D12Device> = None;
    // SAFETY: a device of the test's own.
    unsafe { D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut device) }.unwrap();
    let device = device.unwrap();
    // What the process has of the card's memory, in KiB.
    let used = || {
        use windows::Win32::Graphics::Dxgi::*;
        let mut info = [DXGI_QUERY_VIDEO_MEMORY_INFO::default(); 2];
        // SAFETY: plain questions.
        unsafe {
            let factory: IDXGIFactory4 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)).unwrap();
            let adapter: IDXGIAdapter3 = factory.EnumAdapterByLuid(device.GetAdapterLuid()).unwrap();
            adapter.QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut info[0]).unwrap();
            adapter.QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_NON_LOCAL, &mut info[1]).unwrap();
        }
        (info[0].CurrentUsage + info[1].CurrentUsage) / 1024
    };
    // (None is let go before the end: the driver would give its memory to the next, and nothing be seen.)
    let mut held = Vec::new();
    for kind in [DIRECT, COPY, COMPUTE, LEVELS] {
        let mut grower = Grower::new(&device, kind).unwrap();
        held.append(&mut grower.grow(1).unwrap());
        let before = used();
        let begun = Instant::now();
        let grown = (0..4).flat_map(|_| grower.grow(AT_A_TIME).unwrap()).collect::<Vec<_>>();
        let each = (used() - before) / grown.len() as u64;
        println!("kind {kind}: {} in {:.1} ms, {each} KiB each", grown.len(), begun.elapsed().as_secs_f64() * 1000.0);
        assert!(each < 2048, "an allocator takes {each} KiB");
        assert_eq!(grown.len(), 4 * AT_A_TIME);
        held.extend(grown);
        // SAFETY: as above.
        unsafe { device.GetDeviceRemovedReason() }.unwrap();
    }
    // What a list as long as one may be takes besides, by what the allocator was grown for: nothing, but more where it was
    // grown for a shorter one.
    for (grown_for, long, more) in [(1, 1, false), (4, 4, false), (1, 4, true)] {
        let mut grower = Grower::new(&device, LONG).unwrap();
        grower.times = grown_for;
        for mesh in [true, false] {
            const OF: usize = 8;
            let grown = grower.grow(OF).unwrap();
            let units = crate::onelist::COMMON * long;
            let before = used();
            // SAFETY: as [`Grower::grow`]; each allocator takes one list, and is kept until the card is done.
            unsafe {
                let drawn = grower.drawn.as_ref().unwrap();
                for p in &grown {
                    let l = &grower.list;
                    l.Reset(&p.allocator, None).unwrap();
                    l.SetGraphicsRootSignature(&grower.root);
                    l.OMSetRenderTargets(1, Some(&drawn.views.GetCPUDescriptorHandleForHeapStart()), false, None);
                    l.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
                    grower.draws(drawn, if mesh { [units / 4, 0] } else { [0, units / 3] });
                    l.Close().unwrap();
                    grower.queue.ExecuteCommandLists(&[Some(l.cast().unwrap())]);
                }
                grower.sent += 1;
                grower.queue.Signal(&grower.fence, grower.sent).unwrap();
                grower.fence.SetEventOnCompletion(grower.sent, windows::Win32::Foundation::HANDLE::default()).unwrap();
                device.GetDeviceRemovedReason().unwrap();
            }
            let taken = used().saturating_sub(before) / OF as u64;
            println!("grown for {grown_for}, a list of {long}, mesh {mesh}: {taken} KiB more each");
            held.extend(grown);
            assert_eq!(taken >= 32, more, "a list of {units} units on an allocator grown {grown_for} times: {taken} KiB more");
        }
    }
}

/// geneva (27 Dec 2026): a list of as many copies as one may have, as the streamed levels are sent: into new textures of their
/// own, half of the levels out of upload memory and half out of the texture shown before (or all out of the one or the
/// other), every texture turned at the end. On an allocator grown for them it takes no more memory; on a common one it does. And how long the recording
/// takes while other threads have heaps of upload memory made, which is when it froze.
#[cfg(test)]
#[test]
#[ignore = "needs the card"]
fn a_burst_of_streamed_levels_takes_no_more_memory() {
    use std::mem::transmute_copy;
    use windows::Win32::Graphics::Dxgi::*;
    let mut device: Option<ID3D12Device> = None;
    // SAFETY: a device of the test's own.
    unsafe { D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut device) }.unwrap();
    let device = device.unwrap();
    // SAFETY: plain questions.
    let adapter: IDXGIAdapter3 = unsafe {
        let factory: IDXGIFactory4 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)).unwrap();
        factory.EnumAdapterByLuid(device.GetAdapterLuid()).unwrap()
    };
    let used = || {
        let mut info = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
        // SAFETY: a plain question.
        unsafe { adapter.QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut info) }.unwrap();
        info.CurrentUsage / 1024
    };
    const TEXTURES: usize = LEVELS_MOST / 8;
    const RESTS: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATES(
        D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE.0 | D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE.0 | D3D12_RESOURCE_STATE_COPY_SOURCE.0,
    );
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Width: 512,
        Height: 512,
        DepthOrArraySize: 1,
        MipLevels: 8,
        Format: DXGI_FORMAT_BC7_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        ..Default::default()
    };
    let heap = |kind| D3D12_HEAP_PROPERTIES { Type: kind, ..Default::default() };
    let made = |kind, desc: &D3D12_RESOURCE_DESC, state| {
        let mut made: Option<ID3D12Resource> = None;
        // SAFETY: plain creation.
        unsafe { device.CreateCommittedResource(&heap(kind), D3D12_HEAP_FLAG_NONE, desc, state, None, &mut made) }.unwrap();
        made.unwrap()
    };
    let set = |state| (0..TEXTURES).map(|_| made(D3D12_HEAP_TYPE_DEFAULT, &desc, state)).collect::<Vec<_>>();
    let mut footprints = [D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default(); 8];
    let mut total = 0u64;
    // SAFETY: room for eight.
    unsafe { device.GetCopyableFootprints(&desc, 0, 8, 0, Some(footprints.as_mut_ptr()), None, None, Some(&mut total)) };
    let bytes = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: total,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        ..Default::default()
    };
    let upload = made(D3D12_HEAP_TYPE_UPLOAD, &bytes, D3D12_RESOURCE_STATE_GENERIC_READ);
    let shown = set(RESTS);
    let at = |texture: &ID3D12Resource, i: u32| D3D12_TEXTURE_COPY_LOCATION {
        // SAFETY: lent for the call.
        pResource: unsafe { transmute_copy(texture) },
        Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: i },
    };
    let mut held = Vec::new();
    let mut taken = Vec::new();
    for (busy, uploads) in [(false, 4), (true, 4), (false, 8), (false, 0)] {
        for kind in [LEVELS, DIRECT] {
            let mut grower = Grower::new(&device, kind).unwrap();
            let grown = grower.grow(6).unwrap();
            let sets: Vec<Vec<ID3D12Resource>> = grown.iter().map(|_| set(D3D12_RESOURCE_STATE_COPY_DEST)).collect();
            // SAFETY: plain creation; one wait list for all.
            let (stop, before) = (AtomicBool::new(false), used());
            let mut each = Vec::new();
            let heaps = std::thread::scope(|s| {
                let makers: Vec<_> = (0..if busy { 4 } else { 0 })
                    .map(|_| {
                        s.spawn(|| {
                            let mut n = 0;
                            while !stop.load(Relaxed) {
                                let desc = D3D12_HEAP_DESC {
                                    SizeInBytes: 32 << 20,
                                    Properties: heap(D3D12_HEAP_TYPE_UPLOAD),
                                    Alignment: 0,
                                    Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS,
                                };
                                let mut made: Option<ID3D12Heap> = None;
                                // SAFETY: plain creation.
                                unsafe { device.CreateHeap(&desc, &mut made) }.unwrap();
                                n += 1;
                            }
                            n
                        })
                    })
                    .collect();
                std::thread::sleep(Duration::from_millis(30));
                for (p, new) in grown.iter().zip(&sets) {
                    let begun = Instant::now();
                    // SAFETY: as [`Grower::grow`]; each allocator takes one list, and is kept until the card is done.
                    unsafe {
                        let l = &grower.list;
                        l.Reset(&p.allocator, None).unwrap();
                        for (into, from) in new.iter().zip(&shown) {
                            for (i, f) in footprints[..uploads].iter().enumerate() {
                                let from = D3D12_TEXTURE_COPY_LOCATION {
                                    pResource: transmute_copy(&upload),
                                    Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                                    Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: *f },
                                };
                                l.CopyTextureRegion(&at(into, i as u32), 0, 0, 0, &from, None);
                            }
                            for i in uploads as u32..8 {
                                l.CopyTextureRegion(&at(into, i), 0, 0, 0, &at(from, i), None);
                            }
                        }
                        let turned: Vec<D3D12_RESOURCE_BARRIER> = new
                            .iter()
                            .map(|t| D3D12_RESOURCE_BARRIER {
                                Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
                                Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
                                Anonymous: D3D12_RESOURCE_BARRIER_0 {
                                    Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                                        pResource: transmute_copy(t),
                                        Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                                        StateBefore: D3D12_RESOURCE_STATE_COPY_DEST,
                                        StateAfter: RESTS,
                                    }),
                                },
                            })
                            .collect();
                        l.ResourceBarrier(&turned);
                        l.Close().unwrap();
                        each.push(begun.elapsed().as_secs_f64() * 1000.0);
                        grower.queue.ExecuteCommandLists(&[Some(l.cast().unwrap())]);
                    }
                }
                stop.store(true, Relaxed);
                makers.into_iter().map(|m| m.join().unwrap()).sum::<u32>()
            });
            // SAFETY: as above.
            unsafe {
                grower.sent += 1;
                grower.queue.Signal(&grower.fence, grower.sent).unwrap();
                grower.fence.SetEventOnCompletion(grower.sent, windows::Win32::Foundation::HANDLE::default()).unwrap();
                device.GetDeviceRemovedReason().unwrap();
            }
            let more = used().saturating_sub(before) / grown.len() as u64;
            each.sort_by(f64::total_cmp);
            println!(
                "{} copies, {uploads} in 8 out of a buffer, kind {kind}, {heaps} heaps made meanwhile: {:.2} ms in the middle, {:.2} at most, {more} KiB more each",
                TEXTURES * 8,
                each[each.len() / 2],
                each[each.len() - 1]
            );
            taken.push((kind, more));
            held.extend(grown);
        }
    }
    for (kind, more) in taken {
        if kind == LEVELS {
            assert!(more < 16, "a list of {LEVELS_MOST} copies takes {more} KiB more than the allocator was grown for");
        } else {
            assert!(more >= 64, "a common allocator has room for it: {more} KiB more");
        }
    }
}
