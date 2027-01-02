//! Intel XeSS super resolution in place of the title's FidelityFX upscaler: the third answer of
//! [`crate::dlss`]. A dispatch is the title's own description with its resources as the FSR path hands
//! them over ([`crate::fsr::record`]), read here for Intel's runtime.
//!
//! After vodka's `xess.rs` (skuza-oss/vodka 0.9.0, GPL-3.0), whose reading of the title's description
//! and of the SDK this follows; the recording around the call is shared with FSR here.
//!
//! The runtime is Intel's `libxess.dll` (XeSS SDK, `xess.h`, `xess_d3d12.h`), loaded by path from the
//! folder `xess_path` names, and only once it is asked for. What it asks and how the title gives it:
//! inputs readable by compute programs and the output writable, the jitter in pixels as FidelityFX has
//! it, motion vectors from this frame to the last in pixels at the render size (the description's
//! scale), the inverse of the pre-exposure as the exposure multiplier; and a mask of the places whose
//! past is not to be trusted ([`crate::uncover`], `xess_mask`), without which it leaves ghosts.
//!
//! Measured on an Arc 140T (23 Dec 2026, driver 32.0.101.9261, the library of SDK 3.0.2, which calls
//! itself 2.0.2; a made-up street with known motion at 1920x1080, mean error of 255 against 64 samples a
//! pixel), beside FSR 3.1.6, each without the layer's edge smoothing (`crate::smooth`), which blurs
//! texture ahead of either (one to two more), and here with the mask:
//!
//! | rendered | camera at rest | 12 pixels a frame | thin wires at rest |
//! |---|---|---|---|
//! | 640x352 | 4.2, FSR 7.1 | 6.0, FSR 7.8 | 21, FSR 67 |
//! | 960x540 | 3.3, FSR 4.6 | 4.7, FSR 5.2 | 16, FSR 46 |
//! | 1280x720 | 3.4, FSR 2.8 | 3.7, FSR 3.4 | 16, FSR 24 |
//!
//! Both take about 2 ms of the card; XeSS holds 81 MB whatever the size, FSR 75 to 106. The preset (the
//! ratio's name) changes nothing in the picture. Typeless textures, a depth with its stencil plane among
//! them, give the same picture as typed ones.

use std::ffi::{CStr, c_char, c_void};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::ID3D12Resource;
use windows::core::Interface;

use crate::fsr::{DEPTH_INVERTED, DISPLAY_RESOLUTION_MV, DispatchUpscale, MV_JITTERED};
use crate::object::This;

/// `xess_context_handle_t`.
type Handle = *mut c_void;

/// `xess_d3d12_init_params_t`.
#[repr(C)]
struct Init {
    output: [u32; 2],
    quality: i32,
    flags: u32,
    creation_node_mask: u32,
    visible_node_mask: u32,
    temp_buffer_heap: *mut c_void,
    buffer_heap_offset: u64,
    temp_texture_heap: *mut c_void,
    texture_heap_offset: u64,
    pipeline_library: *mut c_void,
}

/// `xess_d3d12_execute_params_t`.
#[repr(C)]
struct Execute {
    color: *mut c_void,
    velocity: *mut c_void,
    depth: *mut c_void,
    exposure_scale: *mut c_void,
    responsive_mask: *mut c_void,
    output: *mut c_void,
    jitter: [f32; 2],
    exposure: f32,
    reset_history: u32,
    input: [u32; 2],
    /// Where each picture begins in its texture: colour, motion, depth, mask, reserved, output.
    bases: [[u32; 2]; 6],
    descriptor_heap: *mut c_void,
    descriptor_heap_offset: u32,
}

const _: () = {
    assert!(std::mem::size_of::<Init>() == 64);
    assert!(std::mem::offset_of!(Init, temp_buffer_heap) == 24);
    assert!(std::mem::offset_of!(Execute, jitter) == 48);
    assert!(std::mem::offset_of!(Execute, input) == 64);
    assert!(std::mem::offset_of!(Execute, descriptor_heap) == 120);
    assert!(std::mem::size_of::<Execute>() == 136);
};

// `xess_init_flags_t`.
const HIGH_RES_MV: u32 = 1 << 0;
const INVERTED_DEPTH: u32 = 1 << 1;
const EXPOSURE_SCALE_TEXTURE: u32 = 1 << 2;
const RESPONSIVE_PIXEL_MASK: u32 = 1 << 3;
const LDR_INPUT_COLOR: u32 = 1 << 6;
const JITTERED_MV: u32 = 1 << 7;
const ENABLE_AUTOEXPOSURE: u32 = 1 << 8;

/// `FFX_UPSCALE_ENABLE_*` create flags of the title's not named in [`crate::fsr`].
const FFX_HDR: u32 = 1 << 0;
const FFX_AUTO_EXPOSURE: u32 = 1 << 5;

/// The runtime's exports.
struct Api {
    create: unsafe extern "C" fn(*mut c_void, *mut Handle) -> i32,
    build: unsafe extern "C" fn(Handle, *mut c_void, bool, u32) -> i32,
    init: unsafe extern "C" fn(Handle, *const Init) -> i32,
    execute: unsafe extern "C" fn(Handle, *mut c_void, *const Execute) -> i32,
    destroy: unsafe extern "C" fn(Handle) -> i32,
    velocity_scale: unsafe extern "C" fn(Handle, f32, f32) -> i32,
    exposure_multiplier: unsafe extern "C" fn(Handle, f32) -> i32,
    most_responsive: unsafe extern "C" fn(Handle, f32) -> i32,
    logging: unsafe extern "C" fn(Handle, i32, Option<unsafe extern "C" fn(*const c_char, i32)>) -> i32,
}

static API: OnceLock<Api> = OnceLock::new();
static VERSION: OnceLock<String> = OnceLock::new();

/// The runtime's version, where it is ready.
pub fn version() -> Option<String> {
    if ready() { VERSION.get().cloned() } else { None }
}

/// The first answer of [`prepare`] with a host device there.
static ANSWER: OnceLock<Result<String, String>> = OnceLock::new();

/// XeSS can answer: a folder is named for it, the runtime loads and the card takes it. The first ask
/// with a host device loads it.
pub fn ready() -> bool {
    match ANSWER.get() {
        Some(answer) => answer.is_ok(),
        None => prepare().is_ok(),
    }
}

/// Loads the runtime and makes a context to see that the card takes it. Ok: the line to print; Err: why
/// XeSS is not used. The first answer after the host device is there is kept.
pub fn prepare() -> Result<String, String> {
    if ANSWER.get().is_none() && crate::host::host().is_none() {
        return Err("no host D3D12 device yet".into());
    }
    ANSWER.get_or_init(load).clone()
}

fn load() -> Result<String, String> {
    let host = crate::host::host().ok_or("no host D3D12 device")?;
    let folder = larp_core::config::active().xess_path.as_ref().ok_or("xess_path unset (the folder of libxess.dll)")?;
    let (api, version) = library(folder)?;
    let mut probe: Handle = std::ptr::null_mut();
    // SAFETY: the host device and an out pointer; the context made is let go at once.
    let result = unsafe { (api.create)(host.device.as_raw(), &mut probe) };
    if result < 0 || probe.is_null() {
        return Err(format!("XeSS {version} takes no context on this card ({})", says(result)));
    }
    // SAFETY: the context just made.
    unsafe { (api.destroy)(probe) };
    let _ = API.set(api);
    let _ = VERSION.set(version.clone());
    Ok(format!("XeSS {version} from {}", folder.display()))
}

/// The runtime in `folder` and its version.
fn library(folder: &std::path::Path) -> Result<(Api, String), String> {
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LOAD_WITH_ALTERED_SEARCH_PATH, LoadLibraryExW};
    let path = folder.join("libxess.dll").display().to_string();
    let wide: Vec<u16> = path.encode_utf16().chain(Some(0)).collect();
    // SAFETY: a terminated path.
    let module = unsafe { LoadLibraryExW(wide.as_ptr(), std::ptr::null_mut(), LOAD_WITH_ALTERED_SEARCH_PATH) };
    if module.is_null() {
        return Err(format!("{path} did not load"));
    }
    let export = |name: &CStr| {
        // SAFETY: a loaded module and a terminated name.
        unsafe { GetProcAddress(module, name.as_ptr().cast()) }
            .map(|f| f as usize)
            .ok_or_else(|| format!("{path} has no {}", name.to_string_lossy()))
    };
    // SAFETY: the library's exports, of the signatures its headers give them.
    let api = unsafe {
        Api {
            create: std::mem::transmute::<usize, _>(export(c"xessD3D12CreateContext")?),
            build: std::mem::transmute::<usize, _>(export(c"xessD3D12BuildPipelines")?),
            init: std::mem::transmute::<usize, _>(export(c"xessD3D12Init")?),
            execute: std::mem::transmute::<usize, _>(export(c"xessD3D12Execute")?),
            destroy: std::mem::transmute::<usize, _>(export(c"xessDestroyContext")?),
            velocity_scale: std::mem::transmute::<usize, _>(export(c"xessSetVelocityScale")?),
            exposure_multiplier: std::mem::transmute::<usize, _>(export(c"xessSetExposureMultiplier")?),
            most_responsive: std::mem::transmute::<usize, _>(export(c"xessSetMaxResponsiveMaskValue")?),
            logging: std::mem::transmute::<usize, _>(export(c"xessSetLoggingCallback")?),
        }
    };
    let mut v = [0u16; 4];
    // SAFETY: the export, which writes four numbers (`xess_version_t`).
    let known = unsafe { std::mem::transmute::<usize, unsafe extern "C" fn(*mut [u16; 4]) -> i32>(export(c"xessGetVersion")?)(&mut v) };
    Ok((api, if known == 0 { format!("{}.{}.{}", v[0], v[1], v[2]) } else { "?".into() }))
}

/// `xess_result_t`: 0, warnings above it, failures below.
fn says(result: i32) -> String {
    let name = match result {
        0 => "success",
        1 => "warning: a folder is not there",
        2 => "warning: old driver",
        -1 => "unsupported device",
        -2 => "unsupported driver",
        -3 => "uninitialised",
        -4 => "invalid argument",
        -5 => "out of the card's memory",
        -6 => "device error",
        -8 => "invalid context",
        -10 => "unsupported",
        -11 => "a library did not load",
        -12 => "called out of order",
        _ => "unknown",
    };
    format!("{result}, {name}")
}

/// The runtime's warnings and errors, into the log.
unsafe extern "C" fn log(message: *const c_char, level: i32) {
    if !message.is_null() {
        // SAFETY: a terminated string of the runtime's, alive for the call.
        let text = unsafe { CStr::from_ptr(message) }.to_string_lossy();
        if level >= 3 { tracing::error!("XeSS: {text}") } else { tracing::warn!("XeSS: {text}") }
    }
}

/// `xess_quality_settings_t` for a ratio of output to render size: the tightest whose range of input
/// sizes holds it.
fn preset(ratio: f32) -> i32 {
    match ratio {
        r if r <= 1.01 => 106,
        r if r <= 1.51 => 104,
        r if r <= 1.71 => 103,
        r if r <= 2.01 => 102,
        r if r <= 2.31 => 101,
        _ => 100,
    }
}

/// The runtime's flags for the title's create flags, with or without an exposure texture of the title's
/// and a mask of ours.
fn init_flags(ffx: u32, exposure_texture: bool, mask: bool) -> u32 {
    let of = |on: bool, flag: u32| if on { flag } else { 0 };
    of(ffx & FFX_HDR == 0, LDR_INPUT_COLOR)
        | of(ffx & DISPLAY_RESOLUTION_MV != 0, HIGH_RES_MV)
        | of(ffx & MV_JITTERED != 0, JITTERED_MV)
        | of(ffx & DEPTH_INVERTED != 0, INVERTED_DEPTH)
        | of(mask, RESPONSIVE_PIXEL_MASK)
        | if exposure_texture && ffx & FFX_AUTO_EXPOSURE == 0 { EXPOSURE_SCALE_TEXTURE } else { ENABLE_AUTOEXPOSURE }
}

/// What a context runs with.
#[derive(Default)]
struct State {
    /// The flags it was initialised with, at its first dispatch.
    flags: Option<u32>,
    velocity_scale: Option<[f32; 2]>,
    exposure_multiplier: Option<f32>,
    /// The mask handed over last: a context begun with one takes no dispatch without.
    mask: Option<ID3D12Resource>,
    /// The dispatch before went through, so what it left is the frame before this one.
    follows: bool,
}

/// A context of the runtime's, destroyed when the last list that recorded with it has run (each holds a
/// share).
struct Runtime {
    handle: Handle,
    state: Mutex<State>,
}

// SAFETY: the runtime's context is used under `state`'s lock alone.
unsafe impl Send for Runtime {}
// SAFETY: as above.
unsafe impl Sync for Runtime {}

/// geneva (2 Jan 2027): contexts to be destroyed, in a turn of this library's ([`crate::taketurns`]): at once, or when the next one is made.
static LEFT: Mutex<Vec<usize>> = Mutex::new(Vec::new());

fn destroy_left(_: &crate::taketurns::Turn) {
    let left = std::mem::take(&mut *LEFT.lock().unwrap_or_else(|e| e.into_inner()));
    if let Some(api) = API.get() {
        for handle in left {
            // SAFETY: a context the runtime made; no list that recorded with it is still to run.
            unsafe { (api.destroy)(handle as Handle) };
        }
    }
}

impl Drop for Runtime {
    fn drop(&mut self) {
        LEFT.lock().unwrap_or_else(|e| e.into_inner()).push(self.handle as usize);
        if let Some(turn) = crate::taketurns::turn(SHORTLY) {
            destroy_left(&turn);
        }
    }
}

/// The XeSS side of a context the title made.
pub(crate) struct Context {
    /// None where the runtime refused it.
    runtime: OnceLock<Option<Arc<Runtime>>>,
    flags: u32,
    max_render: [u32; 2],
    output: [u32; 2],
}

/// How long the frame generation may have been at its programs for a picture of the title's to wait for it ([`crate::taketurns`]).
const SHORTLY: std::time::Duration = std::time::Duration::from_secs(1);

/// `ffxCreateContext` for XeSS: a context for the title's flags and sizes, its programs built now. geneva (2 Jan 2027): or at one of its
/// pictures, where the frame generation is at its own. That takes some 2.5 s, but 16 s and more the first time on a PC, and the title's
/// thread does not wait for it.
pub(crate) fn create(flags: u32, max_render: [u32; 2], output: [u32; 2]) -> (Context, u32) {
    let context = Context { runtime: OnceLock::new(), flags, max_render, output };
    let answer = match context.runtime(std::time::Duration::from_secs(4)) {
        Some(Some(_)) => crate::ffx::OK,
        Some(None) => crate::ffx::ERROR,
        None => {
            tracing::info!("XeSS: the title's upscaler context is made later, the frame generation is still at its programs");
            crate::ffx::OK
        }
    };
    (context, answer)
}

impl Context {
    /// The runtime's context, made by the first who asks; `Some(None)`: refused. None: not now, the frame generation has been at its
    /// programs for longer than `patience`.
    fn runtime(&self, patience: std::time::Duration) -> Option<Option<Arc<Runtime>>> {
        if let Some(made) = self.runtime.get() {
            return Some(made.clone());
        }
        let turn = crate::taketurns::turn(patience)?;
        destroy_left(&turn);
        let make = || {
            let Self { flags, max_render, output, .. } = *self;
            let refused = |why: String| tracing::error!("XeSS: the title's upscaler context was not made: {why}; its dispatches record nothing");
            let (Some(api), Some(host)) = (API.get(), crate::host::host()) else {
                refused("no runtime or host device".into());
                return None;
            };
            let began = std::time::Instant::now();
            let flags_of_it = init_flags(flags, flags & FFX_AUTO_EXPOSURE == 0, masks(flags));
            let made = Runtime::new(api, host.device.as_raw(), flags_of_it);
            let (runtime, built) = made.map_err(|result| refused(format!("the runtime refused it ({})", says(result)))).ok()?;
            tracing::info!(
                flags = format_args!("{flags:#x}"),
                max_render = format_args!("{}x{}", max_render[0], max_render[1]),
                output = format_args!("{}x{}", output[0], output[1]),
                programs = %says(built),
                build_ms = began.elapsed().as_millis() as u64,
                "XeSS: the title's upscaler context made"
            );
            Some(Arc::new(runtime))
        };
        Some(self.runtime.get_or_init(make).clone())
    }

    /// (The card test: one of its pictures asks for it.)
    #[cfg(test)]
    pub(crate) fn stands(&self) -> bool {
        self.runtime(SHORTLY).is_some_and(|made| made.is_some())
    }
}

/// The title's depth and motion vectors are of the kind the mask is made from, and it is not left out
/// (`xess_mask = 0`).
fn masks(ctx_flags: u32) -> bool {
    larp_core::config::active().xess_mask != Some(false) && ctx_flags & (DEPTH_INVERTED | DISPLAY_RESOLUTION_MV) == DEPTH_INVERTED
}

/// The places of this picture whose past is not to be trusted, marked ([`crate::uncover`]).
fn doubted(list: &crate::host::HostList, ctx_flags: u32, d: &DispatchUpscale) -> Option<ID3D12Resource> {
    if !masks(ctx_flags) {
        return None;
    }
    let named = d.resources.map(|r| r.resource);
    // SAFETY: the dispatch's host resources, alive while its list records.
    let picture = |i: usize| unsafe { ID3D12Resource::from_raw_borrowed(&named[i]) };
    let (depth, motion, reactive) = (picture(1)?, picture(2)?, picture(4));
    // (The depth is inverted, or there were no mask: `masks`.)
    let seen = crate::dlssfg::Seen::now(d.planes, d.fov, true);
    crate::uncover::record(list, &crate::uncover::Frame { depth, motion, reactive, size: d.render, scale: scale_of(d), reset: d.reset != 0, seen })
}

/// What the title's motion vectors are multiplied by for texels of the picture rendered.
fn scale_of(d: &DispatchUpscale) -> [f32; 2] {
    d.vectors_scale.map(|v| if v == 0.0 { 1.0 } else { v })
}

/// A failure, said once.
fn failed(what: &str, result: i32) -> bool {
    static SAID: AtomicBool = AtomicBool::new(false);
    if !SAID.swap(true, Relaxed) {
        tracing::error!(what, result = %says(result), "XeSS: a call failed; the upscaled picture is not written (said once)");
    }
    false
}

/// `ffxDispatch` on an XeSS context: recorded into the title's host list where its dispatch stands.
pub(crate) fn dispatch(ctx: &Context, ctx_flags: u32, desc: *const u8, title_list: This) -> u32 {
    // geneva (2 Jan 2027): (Not now: this picture goes without it, and the next one asks again. The window shows none before the frame
    // generation stands.)
    let Some(made) = ctx.runtime(SHORTLY) else { return crate::ffx::OK };
    let (Some(api), Some(runtime)) = (API.get(), made) else { return crate::ffx::ERROR };
    // (Its first picture has the driver make more, in a turn as well.)
    let first = runtime.state.lock().unwrap_or_else(|e| e.into_inner()).flags.is_none();
    let turn = if first { crate::taketurns::turn(SHORTLY) } else { None };
    if first && turn.is_none() {
        return crate::ffx::OK;
    }
    crate::fsr::record(ctx_flags, desc, title_list, "layer: XeSS upscale", true, |list, d| {
        // (Held whatever the runtime answers: it may have recorded before it failed.)
        list.hold(Box::new(runtime.clone()));
        let mask = doubted(list, ctx_flags, d);
        crate::reel::frame(list, d, mask.as_ref());
        crate::cardzones::own(list, "layer: XeSS upscale");
        runtime.upscale(api, ctx_flags, [ctx.max_render, ctx.output], d, mask)
    })
}

impl Runtime {
    /// A context on `device`, its programs for `flags` built; Err: the runtime's answer.
    fn new(api: &Api, device: *mut c_void, flags: u32) -> Result<(Runtime, i32), i32> {
        let mut handle: Handle = std::ptr::null_mut();
        // SAFETY: a live device and an out pointer.
        let result = unsafe { (api.create)(device, &mut handle) };
        if result < 0 || handle.is_null() {
            return Err(result);
        }
        let made = Runtime { handle, state: Mutex::new(State::default()) };
        // SAFETY: the context just made, a callback that lives as long as the program, no pipeline
        // library.
        let built = unsafe {
            (api.logging)(handle, 2, Some(log));
            (api.build)(handle, std::ptr::null_mut(), true, flags)
        };
        Ok((made, built))
    }

    /// Initialises the context for a title's `ctx_flags` and sizes, at its first dispatch; the flags it
    /// runs with.
    fn begin(&self, api: &Api, ctx_flags: u32, [max_render, output]: [[u32; 2]; 2], exposure: bool, mask: bool) -> Option<u32> {
        let flags = init_flags(ctx_flags, exposure, mask);
        let none = std::ptr::null_mut();
        let init = Init {
            output,
            quality: preset((output[0] as f32 / max_render[0] as f32).max(output[1] as f32 / max_render[1] as f32)),
            flags,
            creation_node_mask: 1,
            visible_node_mask: 1,
            temp_buffer_heap: none,
            buffer_heap_offset: 0,
            temp_texture_heap: none,
            texture_heap_offset: 0,
            pipeline_library: none,
        };
        // geneva (28 Dec 2026): its own pictures and tables, of whole pieces of the PC's memory (`crate::cushion`; the size is a guess).
        crate::cushion::give(128 << 20);
        // SAFETY: a context the runtime made and parameters alive for the call.
        let result = unsafe { (api.init)(self.handle, &init) };
        if result < 0 {
            failed("initialising", result);
            return None;
        }
        if mask {
            // (0.8 where not said: a fifth of the ghost would stay.)
            // SAFETY: an initialised context, under its lock.
            let result = unsafe { (api.most_responsive)(self.handle, 1.0) };
            if result < 0 {
                failed("setting how far the mask reaches", result);
            }
        }
        tracing::info!(flags = format_args!("{flags:#x}"), quality = init.quality, result = %says(result), "XeSS: context initialised");
        Some(flags)
    }

    /// One picture into `d`'s open list; whether the runtime recorded it. `mask`: where not to trust
    /// the past, readable by compute programs, as `d`'s inputs are; its output is writable.
    fn upscale(&self, api: &Api, ctx_flags: u32, sizes: [[u32; 2]; 2], d: &DispatchUpscale, mask: Option<ID3D12Resource>) -> bool {
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let follows = std::mem::take(&mut s.follows);
        let [max_render, asked] = sizes;
        if d.upscale != asked || d.render.contains(&0) || d.render[0] > max_render[0] || d.render[1] > max_render[1] {
            return failed("a dispatch asks sizes the context was not made for", -4);
        }
        let [color, depth, velocity, exposure, .., output] = d.resources.map(|r| r.resource);
        if mask.is_some() {
            s.mask = mask;
        }
        let flags = match s.flags {
            Some(flags) => flags,
            None => {
                let Some(flags) = self.begin(api, ctx_flags, sizes, !exposure.is_null(), s.mask.is_some()) else { return false };
                s.flags = Some(flags);
                flags
            }
        };
        if flags & EXPOSURE_SCALE_TEXTURE != 0 && exposure.is_null() {
            return failed("a dispatch without the exposure texture the context began with", -4);
        }
        let scale = scale_of(d);
        if s.velocity_scale != Some(scale) {
            // SAFETY: an initialised context, under its lock.
            let result = unsafe { (api.velocity_scale)(self.handle, scale[0], scale[1]) };
            if result < 0 {
                return failed("setting the motion vectors' scale", result);
            }
            s.velocity_scale = Some(scale);
        }
        let multiplier = if d.pre_exposure.is_finite() && d.pre_exposure > 0.0 { 1.0 / d.pre_exposure } else { 1.0 };
        if s.exposure_multiplier != Some(multiplier) {
            // SAFETY: as above.
            let result = unsafe { (api.exposure_multiplier)(self.handle, multiplier) };
            if result < 0 {
                return failed("setting the exposure", result);
            }
            s.exposure_multiplier = Some(multiplier);
        }
        let of = |flag: u32, resource: *mut c_void| if flags & flag != 0 { resource } else { std::ptr::null_mut() };
        let params = Execute {
            color,
            velocity,
            depth,
            exposure_scale: of(EXPOSURE_SCALE_TEXTURE, exposure),
            responsive_mask: of(RESPONSIVE_PIXEL_MASK, s.mask.as_ref().map_or(std::ptr::null_mut(), |m| m.as_raw())),
            output,
            jitter: d.jitter,
            exposure: 1.0,
            reset_history: u32::from(d.reset != 0 || !follows),
            input: d.render,
            bases: [[0; 2]; 6],
            descriptor_heap: std::ptr::null_mut(),
            descriptor_heap_offset: 0,
        };
        // SAFETY: an initialised context, an open host list and live host resources in the states the
        // runtime asks.
        let result = unsafe { (api.execute)(self.handle, d.command_list, &params) };
        s.follows = result >= 0;
        s.follows || failed("executing", result)
    }
}

#[cfg(test)]
#[path = "xess_test.rs"]
mod card_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_hold_the_title_s_ratios() {
        assert_eq!([1.0, 1.5, 1.0 / 0.58, 2.0, 3.0].map(preset), [106, 104, 102, 102, 100]);
    }

    #[test]
    fn flags_follow_the_title() {
        // The title's 0x29: HDR, inverted depth, auto exposure.
        assert_eq!(init_flags(0x29, false, false), INVERTED_DEPTH | ENABLE_AUTOEXPOSURE);
        assert_eq!(init_flags(0x29, true, true), INVERTED_DEPTH | RESPONSIVE_PIXEL_MASK | ENABLE_AUTOEXPOSURE);
        assert_eq!(init_flags(DEPTH_INVERTED, true, false), LDR_INPUT_COLOR | INVERTED_DEPTH | EXPOSURE_SCALE_TEXTURE);
    }
}
