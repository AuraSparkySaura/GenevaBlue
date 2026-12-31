//! geneva (27 Dec 2026), `reel = <folder>`: what XeSS gets in sixteen frames in a row, kept as files, for the lab to give
//! it again with changes. The black dots round moving cars (clips of 25 and 26 December) are in no single frame
//! and in none that stands still: they come of what the upscaler makes of the past there.
//!
//! A reel is begun every five minutes, eight at most, and when a file named `now` is put into the folder. `reel-<n>.txt`
//! has a line of numbers for every frame ([`crate::fsr::DispatchUpscale::said`]), and `reel-<n>.bin` the frames one after
//! the other, sixteen bytes a pixel, line by line: the colour in three halves, our mask and the title's own as a byte
//! each (255: not to be trusted), the depth, and the motion vector as the title wrote it in two halves.
//!
//! A frame of a reel costs one small pass and a copy; the memory for it is taken, written out and given back on a thread
//! of its own.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::Interface;

use crate::fsr::DispatchUpscale;
use crate::host::HostList;
use crate::mail::Mail;

const FRAMES: u32 = 16;
const REELS: u32 = 8;
const BETWEEN: Duration = Duration::from_secs(300);
/// Pictures the pass reads, words it writes for a pixel, and views in our heap: a frame's own set each.
const PICTURES: u32 = 5;
const WORDS: usize = 4;
const VIEWS: u32 = PICTURES * 32;

const SOURCE: &str = r#"
cbuffer C : register(b0) { uint2 size; uint given; uint unused; };
Texture2D<float4> colour : register(t0);
Texture2D<float> depth : register(t1);
Texture2D<float2> motion : register(t2);
Texture2D<float> mask : register(t3);        // ours, where `given` & 1
Texture2D<float> reactive : register(t4);    // the title's, where `given` & 2
RWByteAddressBuffer kept : register(u0);

[numthreads(8, 8, 1)]
void main(uint2 at : SV_DispatchThreadID) {
    if (any(at >= size)) return;
    int3 p = int3(at, 0);
    uint3 c = f32tof16(colour.Load(p).rgb);
    uint2 m = f32tof16(motion.Load(p));
    uint ours = (given & 1) ? uint(saturate(mask.Load(p)) * 255 + 0.5) : 0;
    uint theirs = (given & 2) ? uint(saturate(reactive.Load(p)) * 255 + 0.5) : 0;
    kept.Store4(16 * (at.y * size.x + at.x), uint4(c.x | c.y << 16, c.z | ours << 16 | theirs << 24, asuint(depth.Load(p)), m.x | m.y << 16));
}
"#;

fn folder() -> Option<&'static Path> {
    larp_core::config::active().reel.as_deref()
}

struct Pass {
    root: ID3D12RootSignature,
    program: ID3D12PipelineState,
    views: ID3D12DescriptorHeap,
    cpu: usize,
    gpu: u64,
    step: u32,
    next: AtomicU32,
}

// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Pass {}
// SAFETY: as above.
unsafe impl Sync for Pass {}

impl Pass {
    fn new(device: &ID3D12Device) -> windows::core::Result<Pass> {
        use windows::core::s;
        let range = D3D12_DESCRIPTOR_RANGE {
            RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_SRV,
            NumDescriptors: PICTURES,
            BaseShaderRegister: 0,
            RegisterSpace: 0,
            OffsetInDescriptorsFromTableStart: 0,
        };
        let params = [
            crate::host::root_param_constants(0, 4),
            D3D12_ROOT_PARAMETER {
                ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
                Anonymous: D3D12_ROOT_PARAMETER_0 {
                    DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE { NumDescriptorRanges: 1, pDescriptorRanges: &range },
                },
                ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
            },
            D3D12_ROOT_PARAMETER {
                ParameterType: D3D12_ROOT_PARAMETER_TYPE_UAV,
                Anonymous: D3D12_ROOT_PARAMETER_0 { Descriptor: D3D12_ROOT_DESCRIPTOR { ShaderRegister: 0, RegisterSpace: 0 } },
                ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
            },
        ];
        let desc = D3D12_ROOT_SIGNATURE_DESC {
            NumParameters: params.len() as u32,
            pParameters: params.as_ptr(),
            Flags: D3D12_ROOT_SIGNATURE_FLAG_NONE,
            ..Default::default()
        };
        // SAFETY: the descriptions point at live parameters, ranges and code through each call; the rest is plain object
        // creation.
        unsafe {
            let mut blob: Option<windows::Win32::Graphics::Direct3D::ID3DBlob> = None;
            D3D12SerializeRootSignature(&desc, D3D_ROOT_SIGNATURE_VERSION_1, &mut blob, None)?;
            let blob = blob.ok_or_else(windows::core::Error::empty)?;
            let bytes = std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize());
            let root: ID3D12RootSignature = device.CreateRootSignature(0, bytes)?;
            let code = crate::host::compile(SOURCE, s!("main"), s!("cs_5_1"))?;
            let program = device.CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(&root),
                CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
                ..Default::default()
            })?;
            let kind = D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV;
            let views: ID3D12DescriptorHeap = device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: kind,
                NumDescriptors: VIEWS,
                Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                NodeMask: 0,
            })?;
            Ok(Pass {
                cpu: views.GetCPUDescriptorHandleForHeapStart().ptr,
                gpu: views.GetGPUDescriptorHandleForHeapStart().ptr,
                step: device.GetDescriptorHandleIncrementSize(kind),
                views,
                next: AtomicU32::new(0),
                root,
                program,
            })
        }
    }

    /// The pictures (colour, depth, motion, our mask, the title's) of `size` pixels, with their formats, into `kept`.
    fn commands(
        &self,
        device: &ID3D12Device,
        l: &ID3D12GraphicsCommandList,
        pictures: [(Option<&ID3D12Resource>, DXGI_FORMAT); PICTURES as usize],
        size: [u32; 2],
        kept: &ID3D12Resource,
    ) {
        let first = self.next.fetch_add(PICTURES, Relaxed) % VIEWS;
        for (i, (picture, format)) in pictures.iter().enumerate() {
            let view = D3D12_SHADER_RESOURCE_VIEW_DESC {
                Format: *format,
                ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
                Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                    Texture2D: D3D12_TEX2D_SRV { MostDetailedMip: 0, MipLevels: 1, ..Default::default() },
                },
            };
            let to = D3D12_CPU_DESCRIPTOR_HANDLE { ptr: self.cpu + ((first + i as u32) * self.step) as usize };
            // SAFETY: a slot of our heap no list in flight reads ([`VIEWS`]); a live texture or none.
            unsafe { device.CreateShaderResourceView(*picture, Some(&view), to) };
        }
        let given = u32::from(pictures[3].0.is_some()) | u32::from(pictures[4].0.is_some()) << 1;
        let constants: [u32; 4] = [size[0], size[1], given, 0];
        // SAFETY: an open list; slots of our heap as above; a buffer with room for the frame; constants of the root
        // signature's count.
        unsafe {
            l.SetDescriptorHeaps(&[Some(self.views.clone())]);
            l.SetComputeRootSignature(&self.root);
            l.SetPipelineState(&self.program);
            l.SetComputeRoot32BitConstants(0, 4, constants.as_ptr().cast(), 0);
            l.SetComputeRootDescriptorTable(1, D3D12_GPU_DESCRIPTOR_HANDLE { ptr: self.gpu + u64::from(first * self.step) });
            l.SetComputeRootUnorderedAccessView(2, kept.GetGPUVirtualAddress());
            l.Dispatch(size[0].div_ceil(8), size[1].div_ceil(8), 1);
        }
    }
}

/// A reel under way: the buffer a frame is put into, the copies of the frames, and the lines about them.
struct Reel {
    size: [u32; 2],
    kept: ID3D12Resource,
    mail: Mail,
    text: String,
    sent: Vec<u32>,
}

impl Reel {
    fn new(device: &ID3D12Device, size: [u32; 2]) -> windows::core::Result<Reel> {
        let words = (size[0] * size[1]) as usize * WORDS;
        let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: words as u64 * 4,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            ..Default::default()
        };
        let mut kept: Option<ID3D12Resource> = None;
        // SAFETY: plain creation of a buffer.
        unsafe { device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COMMON, None, &mut kept) }?;
        Ok(Reel {
            size,
            kept: kept.ok_or_else(windows::core::Error::empty)?,
            mail: Mail::new(device, words, FRAMES)?,
            text: String::new(),
            sent: Vec::new(),
        })
    }

    /// Everything the card has written of it into the folder, as reel `n`, once it is there.
    fn write(self, folder: &Path, n: u32) -> std::io::Result<()> {
        use std::io::Write;
        let words = (self.size[0] * self.size[1]) as usize * WORDS;
        std::fs::write(folder.join(format!("reel-{n}.txt")), &self.text)?;
        let mut file = std::fs::File::create(folder.join(format!("reel-{n}.bin")))?;
        for &number in &self.sent {
            let end = Instant::now() + Duration::from_secs(5);
            let frame = loop {
                match self.mail.read(number, words) {
                    Some(frame) => break frame,
                    None if Instant::now() > end => return Err(std::io::Error::other("a frame did not come")),
                    None => std::thread::sleep(Duration::from_millis(20)),
                }
            };
            let bytes: Vec<u8> = frame.iter().flat_map(|w| w.to_le_bytes()).collect();
            file.write_all(&bytes)?;
            // (The title reads its world from a disk as well.)
            std::thread::sleep(Duration::from_millis(150));
        }
        Ok(())
    }
}

/// Where the reels are at.
enum At {
    /// None under way; when the next is due, and when the folder was looked at.
    Rest(Instant, Instant),
    /// Its memory is being made.
    Making,
    Running(Box<Reel>),
    Over,
}

static AT: Mutex<Option<At>> = Mutex::new(None);
static MADE: AtomicU32 = AtomicU32::new(0);

fn at() -> std::sync::MutexGuard<'static, Option<At>> {
    AT.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Behind the last frame of a reel: the next is due some minutes on, if there is to be one.
fn rest() -> At {
    if MADE.load(Relaxed) >= REELS { At::Over } else { At::Rest(Instant::now() + BETWEEN, Instant::now()) }
}

/// The upscale `d` with our `mask`, about to be recorded into `list`: into the reel, where one is under way. The list is
/// left with a heap, root signature and pipeline of ours.
pub(crate) fn frame(list: &HostList, d: &DispatchUpscale, mask: Option<&ID3D12Resource>) {
    let Some(folder) = folder() else { return };
    let mut now = at();
    match &mut *now {
        None => *now = Some(rest()),
        Some(At::Making | At::Over) => {}
        Some(At::Rest(due, looked)) => {
            if looked.elapsed() < Duration::from_secs(1) {
                return;
            }
            *looked = Instant::now();
            // (A file named `now`: gone as soon as it is seen.)
            if Instant::now() >= *due || std::fs::remove_file(folder.join("now")).is_ok() {
                *now = Some(At::Making);
                let size = d.render;
                std::thread::spawn(move || {
                    let made = crate::host::host().map(|h| Reel::new(&h.device, size));
                    *at() = Some(match made {
                        Some(Ok(reel)) => At::Running(Box::new(reel)),
                        other => {
                            tracing::warn!("reel: no memory for one: {:?}", other.and_then(Result::err));
                            At::Over
                        }
                    });
                });
            }
        }
        Some(At::Running(reel)) => {
            if reel.size != d.render || !take(reel, list, d, mask) {
                tracing::warn!("reel: given up: the picture has another size or format, or its list writes no word behind a copy");
                // (Lists not yet run may copy into its memory: never given back.)
                if let Some(At::Running(reel)) = now.replace(At::Over) {
                    std::mem::forget(reel);
                }
                return;
            }
            if reel.sent.len() < FRAMES as usize {
                return;
            }
            let n = MADE.fetch_add(1, Relaxed) + 1;
            let Some(At::Running(reel)) = now.replace(rest()) else { return };
            drop(now);
            let folder: PathBuf = folder.to_owned();
            std::thread::spawn(move || match reel.write(&folder, n) {
                Ok(()) => tracing::info!("reel: {FRAMES} frames of the upscaler's kept as reel {n}"),
                Err(e) => tracing::warn!("reel {n}: {e}"),
            });
        }
    }
}

/// One frame into the reel.
fn take(reel: &mut Reel, list: &HostList, d: &DispatchUpscale, mask: Option<&ID3D12Resource>) -> bool {
    static PASS: OnceLock<Option<Pass>> = OnceLock::new();
    let Some(host) = crate::host::host() else { return false };
    let made = || Pass::new(&host.device).map_err(|e| tracing::warn!("reel: no program for it ({e})")).ok();
    let Some(pass) = PASS.get_or_init(made) else { return false };
    let named = d.resources.map(|r| r.resource);
    // SAFETY: the dispatch's host resources, alive while its list records.
    let picture = |i: usize| unsafe { ID3D12Resource::from_raw_borrowed(&named[i]) };
    let (Some(colour), Some(depth), Some(motion)) = (picture(0), picture(1), picture(2)) else { return false };
    // SAFETY: live resources.
    let format = |t: &ID3D12Resource| unsafe { t.GetDesc() }.Format;
    let (Some(near), Some(moved)) = (crate::fog::depth_view(format(depth)), crate::uncover::motion_view(format(motion))) else {
        return false;
    };
    let theirs = picture(4).and_then(|t| Some((t, crate::uncover::share_view(format(t))?)));
    let pictures = [
        (Some(colour), crate::fog::picture_view(format(colour))),
        (Some(depth), near),
        (Some(motion), moved),
        (mask, DXGI_FORMAT_R8_UNORM),
        (theirs.map(|t| t.0), theirs.map_or(DXGI_FORMAT_R8_UNORM, |t| t.1)),
    ];
    use crate::barriers::{Wait, wait};
    crate::cardzones::own(list, "layer: a reel's frame");
    // (The copy of the frame before reads what this one writes.)
    wait(list, Wait::CopyAfter);
    pass.commands(&host.device, list.list(), pictures, d.render, &reel.kept);
    list.keep(&reel.kept);
    wait(list, Wait::CopyBefore);
    let Some(number) = reel.mail.send(list.list(), &reel.kept, 0, (reel.size[0] * reel.size[1]) as usize * WORDS) else { return false };
    reel.sent.push(number);
    reel.text += &format!("{}\n", d.said());
    true
}
