//! The host GPU: one D3D12 device, two queues (`crate::queues`: the title's
//! graphics queue and the layer's own work on one, the title's compute
//! queues on the other), and a window to present on.
//!
//! Submissions are sent ahead and land on a thread of their own ([`late`]);
//! in the timing run every submission is waited for, so CPU and GPU never
//! overlap there.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

use windows::Win32::Foundation::{HANDLE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{CreateEventW, INFINITE, WaitForSingleObject};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{Interface, PCWSTR, w};

use crate::askwhy::{Ask, Who};
use crate::hostmem::Pool;

mod planner;
include!("host/state.rs");
include!("host/device_types.rs");
include!("host/copies.rs");
include!("host/retirement.rs");
include!("host/pictures.rs");
include!("host/release_watch.rs");
include!("host/submission_trace.rs");
include!("host/kernel_state.rs");
include!("host/clocks.rs");
include!("host/callbacks.rs");
include!("host/device.rs");
include!("host/list_types.rs");
include!("host/recording_notes.rs");
include!("host/plane_copies.rs");
include!("host/slice_copies.rs");
include!("host/device_options.rs");
include!("host/scratch.rs");
include!("host/card_work.rs");
include!("host/deferred.rs");
include!("host/submission.rs");
include!("host/flights.rs");
include!("host/pending.rs");
include!("host/copy_order.rs");
include!("host/settle.rs");
include!("host/relay.rs");
include!("host/list_factory.rs");
include!("host/small_lists.rs");
include!("host/copy_queue.rs");
include!("host/card_submission.rs");
include!("host/relay_copies.rs");
include!("host/queue_order.rs");
include!("host/submit.rs");
include!("host/removal.rs");
include!("host/list_lifetime.rs");
include!("host/list_recording.rs");
include!("host/mesh_calls.rs");
include!("host/list_memory.rs");
include!("host/list_deferred.rs");
include!("host/refresh.rs");
include!("host/mapped_copies.rs");
include!("host/fences.rs");
include!("host/mapped_memory.rs");
include!("host/buffers.rs");
include!("host/reports.rs");
include!("host/present.rs");
include!("host/display.rs");
include!("host/shown.rs");
include!("host/memory.rs");
include!("host/faults.rs");
include!("host/window.rs");
include!("host/stand.rs");
