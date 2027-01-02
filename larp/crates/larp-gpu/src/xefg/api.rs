//! Intel's XeSS frame generation and Xe Low Latency libraries (`libxess_fg.dll`, `libxell.dll`): what the layer calls of
//! them, as their headers have it (XeSS SDK 3.0: `xefg_swapchain.h`, `xefg_swapchain_d3d12.h`, `xell.h`).
//! Nothing here knows the layer.

use std::ffi::{CStr, c_char, c_void};
use std::path::Path;

use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Dxgi::DXGI_SWAP_CHAIN_DESC1;
use windows::core::GUID;

/// `xefg_swapchain_handle_t`, `xell_context_handle_t`.
pub type Handle = *mut c_void;

// `xefg_swapchain_init_flags_t`.
pub const INVERTED_DEPTH: u32 = 1 << 0;

// `xefg_swapchain_resource_type_t`.
pub const HUDLESS_COLOR: u32 = 0;
pub const DEPTH: u32 = 1;
pub const MOTION_VECTOR: u32 = 2;
pub const UI: u32 = 3;
pub const BACK_BUFFER: u32 = 4;

/// `XEFG_SWAPCHAIN_RV_ONLY_NOW`: a copy of it is recorded into the list it is named on.
pub const ONLY_NOW: u32 = 1;

/// `XEFG_SWAPCHAIN_UI_MODE_AUTO`: how the interface gets into a generated picture goes by what is named.
pub const UI_AUTO: u32 = 0;

/// `xefg_swapchain_d3d12_init_params_t`.
#[repr(C)]
pub struct Init {
    pub application_swap_chain: *mut c_void,
    pub flags: u32,
    pub most_generated: u32,
    pub creation_node_mask: u32,
    pub visible_node_mask: u32,
    pub temp_buffer_heap: *mut c_void,
    pub buffer_heap_offset: u64,
    pub temp_texture_heap: *mut c_void,
    pub texture_heap_offset: u64,
    pub pipeline_library: *mut c_void,
    pub ui_mode: u32,
}

/// `xefg_swapchain_d3d12_resource_data_t`.
#[repr(C)]
pub struct Tagged {
    pub kind: u32,
    pub validity: u32,
    pub base: [u32; 2],
    pub size: [u32; 2],
    pub resource: *mut c_void,
    pub state: i32,
}

/// `xefg_swapchain_frame_constant_data_t`.
#[repr(C)]
pub struct Constants {
    /// World to camera and camera to clip, row-major, without jitter.
    pub view: [f32; 16],
    pub projection: [f32; 16],
    pub jitter: [f32; 2],
    /// What the motion vectors' numbers are multiplied by to be pixels, from this picture to the one before.
    pub motion_scale: [f32; 2],
    pub reset: u32,
    pub frame_ms: f32,
}

/// `xefg_swapchain_present_status_t`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Status {
    pub shown: u32,
    pub result: i32,
    pub enabled: u32,
}

/// `xefg_swapchain_properties_t`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct Properties {
    pub descriptors: u32,
    pub buffer_heap: u64,
    pub texture_heap: u64,
    pub constants: u64,
    pub most_generated: u32,
}

/// `xell_sleep_params_t`: bit 0 of `bits` is `bLowLatencyMode`.
#[repr(C)]
pub struct SleepMode {
    pub shortest_us: u32,
    pub bits: u32,
}

const _: () = {
    use std::mem::{offset_of, size_of};
    assert!(size_of::<Init>() == 72 && offset_of!(Init, temp_buffer_heap) == 24 && offset_of!(Init, ui_mode) == 64);
    assert!(size_of::<Tagged>() == 40 && offset_of!(Tagged, resource) == 24);
    assert!(size_of::<Constants>() == 152 && offset_of!(Constants, reset) == 144);
    assert!(size_of::<Status>() == 12 && size_of::<SleepMode>() == 8);
    assert!(size_of::<Properties>() == 40 && offset_of!(Properties, most_generated) == 32);
};

pub type Log = unsafe extern "C" fn(*const c_char, u32, *mut c_void);

/// The exports.
pub struct Api {
    pub create: unsafe extern "C" fn(*mut c_void, *mut Handle) -> i32,
    pub destroy: unsafe extern "C" fn(Handle) -> i32,
    pub logging: unsafe extern "C" fn(Handle, u32, Log, *mut c_void) -> i32,
    pub latency: unsafe extern "C" fn(Handle, Handle) -> i32,
    pub init: unsafe extern "C" fn(
        Handle,
        HWND,
        *const DXGI_SWAP_CHAIN_DESC1,
        *const c_void,
        *mut c_void,
        *mut c_void,
        *const Init,
    ) -> i32,
    pub swap_chain: unsafe extern "C" fn(Handle, *const GUID, *mut *mut c_void) -> i32,
    pub properties: unsafe extern "C" fn(Handle, *mut Properties) -> i32,
    pub generated: unsafe extern "C" fn(Handle, u32) -> i32,
    pub enable: unsafe extern "C" fn(Handle, u32) -> i32,
    pub ui: unsafe extern "C" fn(Handle, u32) -> i32,
    pub tag: unsafe extern "C" fn(Handle, *mut c_void, u32, *const Tagged) -> i32,
    pub constants: unsafe extern "C" fn(Handle, u32, *const Constants) -> i32,
    pub present_id: unsafe extern "C" fn(Handle, u32) -> i32,
    pub status: unsafe extern "C" fn(Handle, *mut Status) -> i32,
    /// (For the test alone.)
    #[cfg_attr(not(test), allow(dead_code))]
    pub debug: unsafe extern "C" fn(Handle, u32, u32, *mut c_void) -> i32,
    pub ll_create: unsafe extern "C" fn(*mut c_void, *mut Handle) -> i32,
    pub ll_destroy: unsafe extern "C" fn(Handle) -> i32,
    pub ll_mode: unsafe extern "C" fn(Handle, *const SleepMode) -> i32,
    /// The versions the two libraries call themselves.
    pub versions: [String; 2],
}

/// The two libraries in `folder`: the low latency one first, which the other one looks for.
pub fn load(folder: &Path) -> Result<Api, String> {
    use windows::Win32::System::LibraryLoader::{GetProcAddress, LOAD_WITH_ALTERED_SEARCH_PATH, LoadLibraryExW};
    use windows::core::{HSTRING, PCSTR};
    let open = |name: &str| {
        let path = folder.join(name);
        // SAFETY: a terminated path. Neither library is ever let go.
        unsafe { LoadLibraryExW(&HSTRING::from(path.as_path()), None, LOAD_WITH_ALTERED_SEARCH_PATH) }
            .map_err(|e| format!("{} did not load ({e})", path.display()))
    };
    let (ll, fg) = (open("libxell.dll")?, open("libxess_fg.dll")?);
    let export = |library, name: &CStr| {
        // SAFETY: a loaded library and a terminated name.
        unsafe { GetProcAddress(library, PCSTR(name.as_ptr().cast())) }
            .map(|f| f as usize)
            .ok_or_else(|| format!("no {}", name.to_string_lossy()))
    };
    let version = |library, name| {
        let mut v = [0u16; 4];
        // SAFETY: the export, which writes four numbers (`xefg_swapchain_version_t`, `xell_version_t`).
        let known = unsafe { std::mem::transmute::<usize, unsafe extern "C" fn(*mut [u16; 4]) -> i32>(export(library, name)?)(&mut v) };
        if known == 0 && v[0] == 1 && v[1] >= 3 {
            Ok(format!("{}.{}.{}", v[0], v[1], v[2]))
        } else {
            Err(format!("version {}.{}.{} is not one this was written for (1.3 and on)", v[0], v[1], v[2]))
        }
    };
    let versions = [version(fg, c"xefgSwapChainGetVersion")?, version(ll, c"xellGetVersion")?];
    macro_rules! of {
        ($library:expr, $name:literal) => {
            std::mem::transmute::<usize, _>(export($library, $name)?)
        };
    }
    // SAFETY: the libraries' exports, of the signatures their headers give them.
    unsafe {
        Ok(Api {
            create: of!(fg, c"xefgSwapChainD3D12CreateContext"),
            destroy: of!(fg, c"xefgSwapChainDestroy"),
            logging: of!(fg, c"xefgSwapChainSetLoggingCallback"),
            latency: of!(fg, c"xefgSwapChainSetLatencyReduction"),
            init: of!(fg, c"xefgSwapChainD3D12InitFromSwapChainDesc"),
            swap_chain: of!(fg, c"xefgSwapChainD3D12GetSwapChainPtr"),
            properties: of!(fg, c"xefgSwapChainGetProperties"),
            generated: of!(fg, c"xefgSwapChainSetNumInterpolatedFrames"),
            enable: of!(fg, c"xefgSwapChainSetEnabled"),
            ui: of!(fg, c"xefgSwapChainSetUiCompositionState"),
            tag: of!(fg, c"xefgSwapChainD3D12TagFrameResource"),
            constants: of!(fg, c"xefgSwapChainTagFrameConstants"),
            present_id: of!(fg, c"xefgSwapChainSetPresentId"),
            status: of!(fg, c"xefgSwapChainGetLastPresentStatus"),
            debug: of!(fg, c"xefgSwapChainEnableDebugFeature"),
            ll_create: of!(ll, c"xellD3D12CreateContext"),
            ll_destroy: of!(ll, c"xellDestroyContext"),
            ll_mode: of!(ll, c"xellSetSleepMode"),
            versions,
        })
    }
}

/// A result of either library's (`xefg_swapchain_result_t`, `xell_result_t`): 0, warnings above it, failures below.
pub fn says(result: i32) -> String {
    let name = match result {
        0 => "success",
        2 => "warning: old driver",
        3 => "warning: too few frames",
        4 => "warning: frame numbers out of order",
        5 => "warning: no status of the last present",
        6 => "warning: sizes differ from the frame before",
        -1 => "unsupported device",
        -2 => "unsupported driver",
        -3 => "uninitialised",
        -4 => "invalid argument",
        -5 => "out of the card's memory",
        -6 => "device error",
        -7 => "not implemented",
        -8 => "invalid context",
        -9 => "not finished yet",
        -10 => "unsupported",
        -11 => "a library did not load",
        -12 => "the inputs do not fit the way the interface is handled",
        -13 => "wrong output",
        -14 => "not enough inputs",
        -15 => "low latency not supported",
        -16 => "low latency library too old",
        -17 => "a Windows call failed",
        -18 => "DXGI: invalid call",
        -19 => "the swap chain is still held",
        -20 => "descriptor heap",
        -21 => "called out of order",
        _ => "unknown",
    };
    format!("{result}, {name}")
}
