#[link(name = "gdi32", kind = "raw-dylib")]
unsafe extern "system" {
    fn D3DKMTGetDeviceState(query: *mut KernelState) -> i32;
}

/// `D3DKMT_GETDEVICESTATE`: the kernel's number for the device, what is asked, and room for any
/// of its answers.
#[repr(C)]
struct KernelState {
    device: u32,
    kind: u32,
    answer: [u64; 8],
}

/// Asks the graphics kernel for one state of the device it knows as `device`.
fn kernel_state(device: u32, kind: u32) -> Option<[u64; 8]> {
    let mut query = KernelState { device, kind, answer: [0; 8] };
    // SAFETY: the structure the call takes, with more room than its largest answer; a number that
    // is no device of this process is refused.
    (unsafe { D3DKMTGetDeviceState(&mut query) } == 0).then_some(query.answer)
}

/// The words for `D3DKMT_DEVICEEXECUTION_STATE`.
const KERNEL_STATES: [&str; 8] =
    ["?", "active", "reset", "hung", "stopped", "out of memory", "a bad access", "a page fault"];

/// geneva (2026-12-23): why the graphics kernel dropped the host device, for the report of a
/// loss. `GetDeviceRemovedReason` answers "hung" to nearly all of them, and DRED names an address
/// only for a page fault it was told of; the kernel keeps the state itself (hung, out of memory, a
/// page fault) with the fault's stage, code and address. The runtime does not give out the
/// kernel's number for its device, so every number this process may hold is asked: a few ten
/// thousand refused queries, once, when the run is over anyway.
fn kernel_says() -> String {
    const EXECUTION: u32 = 1;
    const RESET: u32 = 3;
    const PAGE_FAULT: u32 = 5;
    let mut said = Vec::new();
    for high in [0x4000_0000u32, 0x8000_0000, 0xc000_0000, 0] {
        for index in 1..16384u32 {
            let device = high | (index << 6);
            let Some(state) = kernel_state(device, EXECUTION) else { continue };
            let name = KERNEL_STATES.get(state[0] as u32 as usize).copied().unwrap_or("a state without a name");
            let mut text = format!("device {device:#x} is {name}");
            if let Some(reset) = kernel_state(device, RESET)
                && reset[0] != 0
            {
                text.push_str(&format!(", reset flags {:#x}", reset[0]));
            }
            if let Some(fault) = kernel_state(device, PAGE_FAULT)
                && fault[..4] != [0; 4]
            {
                text.push_str(&format!(
                    ", fault at {:#x}: stage {}, table entry {}, flags {:#x}, code {:#x}, after command {}",
                    fault[3],
                    fault[1] as u32,
                    (fault[1] >> 32) as u32,
                    fault[2] as u32,
                    (fault[2] >> 32) as u32,
                    fault[0]
                ));
            }
            said.push(text);
        }
    }
    if said.is_empty() { "no device of ours was found".to_owned() } else { said.join("; ") }
}

#[cfg(test)]
#[test]
fn no_device_no_state() {
    // (A process that made no device holds none: nothing is found, nothing is upset.)
    assert!(kernel_state(0x7fff_ffc0, 1).is_none());
}
