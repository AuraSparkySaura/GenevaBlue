//! Where every thread is: `stacks=<seconds>[,<seconds>...]` prints
//! each thread's unwound stack as `module+rva` that many seconds after
//! [`dump_stacks_on_schedule`], to find what a title waits on.

use std::ffi::c_void;

use windows_sys::Wdk::System::Threading::{
    NtQueryInformationThread, ThreadBasicInformation, ThreadQuerySetWin32StartAddress,
};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE, LocalFree};
use windows_sys::Win32::System::Diagnostics::Debug::{
    CONTEXT, CONTEXT_FULL_AMD64, GetThreadContext,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcessId, GetCurrentThreadId, GetThreadDescription, OpenThread, ResumeThread,
    SuspendThread, THREAD_GET_CONTEXT, THREAD_QUERY_INFORMATION, THREAD_SUSPEND_RESUME,
};

use crate::crash::{MAX_FRAMES, Sixteen, locate, unwind_copied};

/// Reads `stacks` and, if set, starts a thread that prints every
/// thread's stack at each listed time (seconds from now).
pub fn dump_stacks_on_schedule() {
    let Some(list) = larp_core::config::active().stacks.as_deref() else {
        return;
    };
    let mut times: Vec<f64> = list
        .split(',')
        .filter_map(|t| t.trim().parse().ok())
        .collect();
    times.sort_by(f64::total_cmp);
    let start = std::time::Instant::now();
    std::thread::spawn(move || {
        for t in times {
            let at = std::time::Duration::from_secs_f64(t.max(0.0));
            std::thread::sleep(at.saturating_sub(start.elapsed()));
            dump_stacks();
        }
    });
}

/// `THREAD_BASIC_INFORMATION` (ntddk).
#[repr(C)]
struct BasicInfo {
    exit_status: i32,
    teb: *const usize,
    client_id: [usize; 2],
    affinity: usize,
    priority: i32,
    base_priority: i32,
}

/// `GetThreadContext` wants a 16-byte aligned context.
#[repr(C, align(16))]
struct Aligned(CONTEXT);

/// Prints every other thread's stack to stderr. Each thread is suspended
/// only while its context and its stack are copied ([`frames_of`]).
pub fn dump_stacks() {
    let ids = thread_ids();
    larp_core::errln!("larp: stacks of {} threads", ids.len());
    for id in ids {
        let Some(thread) = open(id) else { continue };
        let (frames, (priority, base)) = frames_of(thread.0);
        larp_core::errln!(
            "  thread {id} \"{}\" start {} priority {priority} (base {base})",
            name_of(thread.0),
            locate(start_of(thread.0))
        );
        for (i, pc) in frames.into_iter().enumerate() {
            larp_core::errln!("    #{i:<2} {}", locate(pc as usize));
        }
    }
}

/// An open thread, closed at its end.
struct Open(HANDLE);

impl Drop for Open {
    fn drop(&mut self) {
        // SAFETY: we opened it.
        unsafe { CloseHandle(self.0) };
    }
}

/// Thread `id` of this process, to be read; none once it has ended.
fn open(id: u32) -> Option<Open> {
    // SAFETY: opens a thread of our own process.
    let thread = unsafe { OpenThread(THREAD_SUSPEND_RESUME | THREAD_GET_CONTEXT | THREAD_QUERY_INFORMATION, 0, id) };
    (!thread.is_null()).then_some(Open(thread))
}

/// The calls thread `id` is in, the innermost first ([`locate`] names them); none if it cannot be read or is the
/// caller itself. It stands still meanwhile, as at [`dump_stacks`].
pub fn thread_calls(id: u32) -> Vec<u64> {
    // SAFETY: a plain query.
    if id == unsafe { GetCurrentThreadId() } {
        return Vec::new();
    }
    open(id).map_or_else(Vec::new, |thread| frames_of(thread.0).0)
}

/// The processor cycles thread `id` has used since its start; none once it has ended.
pub fn thread_cycles(id: u32) -> Option<u64> {
    /// `THREAD_CYCLE_TIME_INFORMATION` (ntddk).
    #[repr(C)]
    #[derive(Default)]
    struct Cycles {
        used: u64,
        current: u64,
    }
    const THREAD_CYCLE_TIME: i32 = 23;
    let thread = open(id)?;
    let mut cycles = Cycles::default();
    // SAFETY: writes `cycles`, whose layout and size are the system's.
    let status = unsafe {
        NtQueryInformationThread(
            thread.0,
            THREAD_CYCLE_TIME,
            (&raw mut cycles).cast(),
            size_of::<Cycles>() as u32,
            std::ptr::null_mut(),
        )
    };
    (status == 0).then_some(cycles.used)
}

/// Every other thread of this process.
pub fn thread_ids() -> Vec<u32> {
    let mut ids = Vec::new();
    // SAFETY: plain queries and a snapshot of this process's threads.
    let (me, process, snapshot) = unsafe {
        (
            GetCurrentThreadId(),
            GetCurrentProcessId(),
            CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0),
        )
    };
    if snapshot == INVALID_HANDLE_VALUE {
        return ids;
    }
    // SAFETY: zeroed is a valid THREADENTRY32; its size is set before use.
    let mut entry: THREADENTRY32 = unsafe { std::mem::zeroed() };
    entry.dwSize = size_of::<THREADENTRY32>() as u32;
    // SAFETY: `snapshot` is open; `entry` is sized.
    let mut more = unsafe { Thread32First(snapshot, &mut entry) } != 0;
    while more {
        if entry.th32OwnerProcessID == process && entry.th32ThreadID != me {
            ids.push(entry.th32ThreadID);
        }
        // SAFETY: as above.
        more = unsafe { Thread32Next(snapshot, &mut entry) } != 0;
    }
    // SAFETY: we opened it.
    unsafe { CloseHandle(snapshot) };
    ids
}

/// The thread's frames and its current and base scheduling priority (0-31).
///
/// geneva (1 Jan 2027): it stands still only while its stack is copied into memory allocated before; its calls are found from the copy. The
/// unwinder waits for a lock of the system's (the table of the loaded modules), and before, it was asked while the thread stood: one that was
/// just loading a module would have held that lock for ever, and everything with it.
fn frames_of(thread: HANDLE) -> (Vec<u64>, (i32, i32)) {
    let mut frames = Vec::with_capacity(MAX_FRAMES);
    let mut info: BasicInfo = BasicInfo {
        exit_status: 0,
        teb: std::ptr::null(),
        client_id: [0; 2],
        affinity: 0,
        priority: 0,
        base_priority: 0,
    };
    // SAFETY: writes `info`, whose layout and size are the system's.
    let status = unsafe {
        NtQueryInformationThread(
            thread,
            ThreadBasicInformation,
            (&raw mut info).cast(),
            size_of::<BasicInfo>() as u32,
            std::ptr::null_mut(),
        )
    };
    if status != 0 || info.teb.is_null() {
        return (frames, (0, 0));
    }
    // SAFETY: the TEB of a live thread of this process: its NT_TIB holds
    // the stack base at +8 and the stack limit at +0x10.
    let (high, low) = unsafe { (info.teb.add(1).read(), info.teb.add(2).read()) };
    // SAFETY: zeroed is a valid CONTEXT.
    let mut context = Aligned(unsafe { std::mem::zeroed() });
    context.0.ContextFlags = CONTEXT_FULL_AMD64;
    // (Room for all of it: of a stack that is cut, the unwinder would read what lies behind the last call's piece.)
    let mut stack: Vec<Sixteen> = Vec::with_capacity(high.saturating_sub(low) / 16);
    // SAFETY: suspends, reads and resumes a thread that is not this one; nothing in between allocates or takes a lock. From its stack
    // pointer to its base a stack is there, and the copy has the room.
    let read = unsafe {
        if SuspendThread(thread) == u32::MAX {
            return (frames, (info.priority, info.base_priority));
        }
        let read = GetThreadContext(thread, &mut context.0) != 0;
        // (Both ends of a stack divide by 16, so this is still within it.)
        let at = context.0.Rsp as usize & !15;
        if read && (low..high).contains(&at) {
            let pieces = (high - at) / 16;
            std::ptr::copy_nonoverlapping(at as *const Sixteen, stack.as_mut_ptr(), pieces);
            stack.set_len(pieces);
        }
        ResumeThread(thread);
        read
    };
    if read {
        unwind_copied(context.0, context.0.Rsp & !15, &stack, &mut frames);
    }
    (frames, (info.priority, info.base_priority))
}

fn start_of(thread: HANDLE) -> usize {
    let mut start = 0usize;
    // SAFETY: writes one pointer-sized start address.
    unsafe {
        NtQueryInformationThread(
            thread,
            ThreadQuerySetWin32StartAddress,
            (&raw mut start).cast(),
            size_of::<usize>() as u32,
            std::ptr::null_mut(),
        )
    };
    start
}

fn name_of(thread: HANDLE) -> String {
    let mut name = std::ptr::null_mut();
    // SAFETY: the system allocates the string; we free it with LocalFree.
    unsafe {
        if GetThreadDescription(thread, &mut name) < 0 || name.is_null() {
            return String::new();
        }
        let len = (0..).take_while(|&i| *name.add(i) != 0).count();
        let text = String::from_utf16_lossy(std::slice::from_raw_parts(name, len));
        LocalFree(name.cast::<c_void>());
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Some calls deep, with room on the stack between them, and with numbers that are kept over the call (built for a release: in vector
    /// registers, which each call puts on the stack).
    #[inline(never)]
    fn down(levels: u32, tell: &std::sync::mpsc::Sender<u32>, wait: &std::sync::mpsc::Receiver<()>) -> f64 {
        let room = std::hint::black_box([f64::from(levels); 700]);
        let [a, b] = std::hint::black_box([f64::from(levels) * 1.5, 0.25]);
        if levels > 0 {
            return down(levels - 1, tell, wait) * a + b + room[levels as usize];
        }
        // SAFETY: a plain query.
        tell.send(unsafe { GetCurrentThreadId() }).unwrap();
        let _ = wait.recv();
        room[3] + a * b
    }

    /// The calls of a thread that stands, found on its stack itself, as before the copy.
    fn in_place(id: u32) -> Vec<u64> {
        let (thread, mut frames) = (open(id).unwrap(), Vec::with_capacity(MAX_FRAMES));
        let mut info = BasicInfo { exit_status: 0, teb: std::ptr::null(), client_id: [0; 2], affinity: 0, priority: 0, base_priority: 0 };
        // SAFETY: as [`frames_of`]; the thread waits and loads nothing.
        unsafe {
            NtQueryInformationThread(thread.0, ThreadBasicInformation, (&raw mut info).cast(), size_of::<BasicInfo>() as u32, std::ptr::null_mut());
            let (high, low) = (info.teb.add(1).read(), info.teb.add(2).read());
            let mut context = Aligned(std::mem::zeroed());
            context.0.ContextFlags = CONTEXT_FULL_AMD64;
            assert_ne!(SuspendThread(thread.0), u32::MAX);
            assert_ne!(GetThreadContext(thread.0, &mut context.0), 0);
            crate::crash::unwind_into(context.0, low, high, &mut frames);
            ResumeThread(thread.0);
        }
        frames
    }

    #[test]
    fn a_copied_stack_tells_the_same_calls() {
        let ((tell, told), (go, wait)) = (std::sync::mpsc::channel(), std::sync::mpsc::channel());
        let thread = std::thread::spawn(move || down(9, &tell, &wait));
        let id = told.recv().unwrap();
        // (Until it waits.)
        std::thread::sleep(std::time::Duration::from_millis(100));
        let (copied, before) = (thread_calls(id), in_place(id));
        assert_eq!(copied, before);
        let deep = copied.iter().filter(|&&at| copied.iter().filter(|&&other| other == at).count() >= 8).count();
        assert!(deep >= 8 && copied.len() > 14, "{} calls, {deep} of the one that calls itself", copied.len());
        go.send(()).unwrap();
        thread.join().unwrap();
    }
}
