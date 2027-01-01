
/// Sets what a host GPU failure does (the runtime's crash report).
pub fn on_failure(report: fn(&str) -> !) {
    let _ = RUNTIME.on_failure.set(report);
}


/// Adds to what the runtime prints with each diagnostics report.
pub fn on_report(report: fn()) {
    RUNTIME.on_report.lock().unwrap_or_else(|e| e.into_inner()).push(report);
}


/// Sets what the runtime prints with each report, in every build.
pub fn on_every_report(report: fn()) {
    let _ = RUNTIME.on_every_report.set(report);
}


/// Sets what each of the layer's frame threads calls first.
pub fn on_frame_thread(start: fn()) {
    let _ = RUNTIME.on_frame_thread.set(start);
}

/// Called first by each of the layer's frame threads: the relay, its
/// helper and the lander, the memory value watcher, the shadow refresh
/// workers, the texture thread, the frame pacer. The layer's other
/// threads (pipeline compiles, writers, watchers, the window) do not call
/// it.
pub(crate) fn frame_thread() {
    if let Some(start) = RUNTIME.on_frame_thread.get() {
        start();
    }
}

/// geneva (1 Jan 2027): held by a thread of ours whose work others wait for without a limit. If the thread ends by a panic the run ends with
/// its name: a picture that stands still says nothing.
pub(crate) struct Needed;

impl Drop for Needed {
    fn drop(&mut self) {
        if std::thread::panicking() {
            let thread = std::thread::current();
            fail(format_args!("the thread {} ended by a fault of its own, and others wait for its work", thread.name().unwrap_or("?")));
        }
    }
}

/// The report of a failure asks the driver and takes locks that a thread which stands may hold. If it does not come back within so many
/// seconds the run ends without it.
#[cfg(not(test))]
fn ends_in(seconds: u64) {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let _ = std::thread::Builder::new().name("larp-last-word".into()).spawn(move || {
            use windows_sys::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};
            std::thread::sleep(std::time::Duration::from_secs(seconds));
            // SAFETY: ends this process, with the code its report would end it with.
            unsafe { TerminateProcess(GetCurrentProcess(), 0x887A_0005) };
        });
    });
}

/// Ends the run on a host GPU failure: what failed, the removal reason and
/// the debug layer's first error, if any (`d3d12_debug=1` names
/// the command, on a D3D12 that has the layer).
pub(crate) fn fail(what: std::fmt::Arguments) -> ! {
    let mut text = what.to_string();
    #[cfg(not(test))]
    ends_in(30);
    let mut removed = false;
    if let Some(host) = host() {
        // SAFETY: a plain query.
        if let Err(e) = unsafe { host.device.GetDeviceRemovedReason() } {
            removed = true;
            text.push_str(&format!("; device removed: {e}"));
            log_removal_context();
            // geneva (Intel port, 2026-12-06): the device-removed data on every path that ends here
            // (it was only added where a submission found the loss; an early run found it
            // making a list for the copy queue, and the fault's address was not written).
            if dred_on() && !text.contains("page fault at") {
                text.push_str(&host.removal_data(&[]));
            }
        }
        match host.log_messages() {
            Some(first) => text.push_str(&format!("; debug layer: {first}")),
            None if host.messages.is_none() => text.push_str(
                "; no debug layer messages (d3d12_debug=1, where the D3D12 has the layer; \
                 vkd3d-proton has none, and reports a fault in its own log with VKD3D_CONFIG=fault and \
                 VKD3D_DEBUG=err)",
            ),
            None => {}
        }
    }
    tracing::error!("{text}");
    // The card driver's dump of the fault, if Aftermath is on: written by
    // a thread of the driver's, which the end of the process would cut off.
    #[cfg(feature = "aftermath")]
    if removed {
        crate::aftermath::wait_dump();
    }
    // vkd3d-proton marks the device removed before it writes its fault
    // report (up to 5 s to see the loss, 1 s for the driver's report: its
    // `device.c`, `d3d12_device_report_fault`); ending the process at once
    // would cut the report off.
    if removed && let Some(config) = vkd3d_reports_faults() {
        tracing::error!("device removal: the process ends in 6 s, after vkd3d-proton's fault report (VKD3D_CONFIG={config})");
        std::thread::sleep(std::time::Duration::from_secs(6));
    }
    match RUNTIME.on_failure.get() {
        Some(report) => report(&text),
        None => std::process::abort(),
    }
}

