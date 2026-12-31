//! geneva (20 Dec 2026): Windows stand-ins for the pieces of PengVIn's runtime that RICO calls. RICO was
//! written for a Linux host that maps the title itself; here the title is a Windows process image, so memory
//! is reached with the Windows API and a thread of ours is already a thread the title's code may run on.
//! Each module keeps the name and the signatures of the one it stands in for, so RICO's own files stay as
//! they came (only the paths were rewritten).

pub(crate) mod linux {
    pub(crate) mod mem {
        use std::io;
        use std::ops::Range;
        use std::ptr::NonNull;
        use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
        use windows_sys::Win32::System::Memory::{
            MEM_COMMIT, MEM_FREE, MEM_RESERVE, MEMORY_BASIC_INFORMATION, PAGE_EXECUTE_READ, PAGE_EXECUTE_READWRITE,
            PAGE_READWRITE, VirtualAlloc, VirtualProtect, VirtualQuery,
        };
        use windows_sys::Win32::System::Threading::GetCurrentProcess;

        pub(crate) const PAGE: usize = 4096;
        /// Windows hands out address space in steps of this.
        const STEP: usize = 0x1_0000;
        /// How far a `rel32` reaches, less a margin for the image's own size.
        const REACH: usize = 0x7000_0000;

        pub(crate) struct Reservation {
            pub(crate) range: Range<usize>,
        }

        fn query(at: usize) -> Option<MEMORY_BASIC_INFORMATION> {
            // SAFETY: all-zero is a valid value of this plain structure.
            let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
            // SAFETY: a valid out pointer of the size given; any address may be asked about.
            let got = unsafe { VirtualQuery(at as *const _, &mut info, size_of::<MEMORY_BASIC_INFORMATION>()) };
            (got != 0).then_some(info)
        }

        /// The whole allocation `at` lies in (for the image: from its base to its end).
        pub(crate) fn reservation(at: usize) -> Option<Reservation> {
            let first = query(at)?;
            if first.State == MEM_FREE {
                return None;
            }
            let base = first.AllocationBase as usize;
            let mut end = first.BaseAddress as usize + first.RegionSize;
            while let Some(next) = query(end) {
                if next.State == MEM_FREE || next.AllocationBase as usize != base || next.RegionSize == 0 {
                    break;
                }
                end = next.BaseAddress as usize + next.RegionSize;
            }
            Some(Reservation { range: base..end })
        }

        /// `len` bytes (whole pages, read and write) within `rel32` reach of every byte of `range`.
        pub(crate) fn near(range: Range<usize>, len: usize) -> io::Result<NonNull<u8>> {
            let invalid = || io::Error::from(io::ErrorKind::InvalidInput);
            let len = len.checked_next_multiple_of(PAGE).filter(|&len| len > 0 && range.start <= range.end).ok_or_else(invalid)?;
            let lowest = range.end.saturating_sub(REACH).max(STEP);
            let highest = range.start.checked_add(REACH).ok_or_else(invalid)?;
            // Above the image first (the loader keeps the space below busier), then below it.
            let above = (range.end.next_multiple_of(STEP)..highest).step_by(STEP);
            let below = (lowest.next_multiple_of(STEP)..range.start).step_by(STEP).rev();
            for at in above.chain(below) {
                let Some(info) = query(at) else { continue };
                if info.State != MEM_FREE || info.RegionSize < len {
                    continue;
                }
                // SAFETY: asks for free address space at a fixed place; null if another thread took it.
                let got = unsafe { VirtualAlloc(at as *const _, len, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE) };
                if let Some(page) = NonNull::new(got.cast::<u8>()) {
                    return Ok(page);
                }
            }
            Err(io::Error::from(io::ErrorKind::OutOfMemory))
        }

        fn flush(at: usize, len: usize) {
            // SAFETY: our own process; the range was just written by us.
            unsafe { FlushInstructionCache(GetCurrentProcess(), at as *const _, len) };
        }

        /// Makes `len` bytes at `at` code that can no longer be written.
        pub(crate) fn seal(at: NonNull<u8>, len: usize) -> io::Result<()> {
            let mut old = 0;
            // SAFETY: pages of ours (from `near` or `code`), given a new protection.
            if unsafe { VirtualProtect(at.as_ptr().cast(), len, PAGE_EXECUTE_READ, &mut old) } == 0 {
                return Err(io::Error::last_os_error());
            }
            flush(at.as_ptr() as usize, len);
            Ok(())
        }

        /// Runs `f` over `len` bytes at `at` made writable for the call, and puts the protection back.
        /// # Safety
        /// `at..at + len` is mapped memory that no thread runs or reads while `f` writes it.
        pub(crate) unsafe fn patch<R>(at: usize, len: usize, f: impl FnOnce(&mut [u8]) -> R) -> io::Result<R> {
            let mut old = 0;
            // SAFETY: per the caller the range is mapped; execute stays on, in case the page is the running one.
            if unsafe { VirtualProtect(at as *const _, len, PAGE_EXECUTE_READWRITE, &mut old) } == 0 {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: writable now, and per the caller nothing else uses the bytes meanwhile.
            let out = f(unsafe { std::slice::from_raw_parts_mut(at as *mut u8, len) });
            let mut was = 0;
            // SAFETY: the same range, back to what it was.
            unsafe { VirtualProtect(at as *const _, len, old, &mut was) };
            flush(at, len);
            Ok(out)
        }

        /// A sealed page of code holding `bytes`, anywhere in the address space.
        pub(crate) fn code(bytes: &[u8]) -> io::Result<NonNull<u8>> {
            if bytes.is_empty() {
                return Err(io::Error::from(io::ErrorKind::InvalidInput));
            }
            let len = bytes.len().next_multiple_of(PAGE);
            // SAFETY: fresh pages of our own.
            let got = unsafe { VirtualAlloc(std::ptr::null(), len, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE) };
            let page = NonNull::new(got.cast::<u8>()).ok_or_else(io::Error::last_os_error)?;
            // SAFETY: `len` writable bytes just made, at least `bytes.len()` of them.
            unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), page.as_ptr(), bytes.len()) };
            seal(page, len)?;
            Ok(page)
        }
    }

    pub(crate) mod fault {
        use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
        use windows_sys::Win32::System::Threading::GetCurrentProcess;

        /// Fills `out` from `at`, whatever `at` is: false where any byte of the range cannot be read.
        pub(crate) fn read(at: usize, out: &mut [u8]) -> bool {
            if out.is_empty() {
                return true;
            }
            let mut got = 0usize;
            // SAFETY: the system checks the source range itself and fails the call where it is not readable;
            // the destination is `out`.
            let ok = unsafe { ReadProcessMemory(GetCurrentProcess(), at as *const _, out.as_mut_ptr().cast(), out.len(), &mut got) };
            ok != 0 && got == out.len()
        }
    }

    pub(crate) mod title {
        /// A type every bit pattern of its size is a valid value of.
        /// # Safety
        /// No padding, and any bytes of the type's size are a valid value.
        pub(crate) unsafe trait Bits: Copy + 'static {}
        macro_rules! numbers_are_bits {
            ($($t:ty),*) => {
                // SAFETY: primitive numbers: no padding, every bit pattern a value.
                $(unsafe impl Bits for $t {})*
            };
        }
        numbers_are_bits!(u8, u16, u32, u64, usize, i8, i16, i32, i64, isize, f32, f64);
        // SAFETY: an array of such elements has no padding either.
        unsafe impl<T: Bits, const N: usize> Bits for [T; N] {}

        /// The value at `at` in the title's memory, None where it cannot be read.
        pub(crate) fn read<T: Bits>(at: usize) -> Option<T> {
            // SAFETY: all-zero bytes are a valid `T`, as every bit pattern is.
            let mut value: T = unsafe { std::mem::zeroed() };
            // SAFETY: the bytes of a `Bits` value, borrowed exclusively; any bytes written leave a valid value.
            let bytes = unsafe { std::slice::from_raw_parts_mut((&raw mut value).cast::<u8>(), size_of::<T>()) };
            super::fault::read(at, bytes).then_some(value)
        }
    }

    pub(crate) mod thread {
        /// What a thread is for. The Linux host sets priorities by it; here every class is a plain thread.
        #[derive(Clone, Copy, Debug)]
        #[allow(dead_code)]
        pub(crate) enum Class {
            Io,
            Background,
        }

        pub(crate) fn spawn<F, T>(_class: Class, name: &str, stack: usize, f: F) -> std::io::Result<std::thread::JoinHandle<T>>
        where
            F: FnOnce() -> T + Send + 'static,
            T: Send + 'static,
        {
            let mut builder = std::thread::Builder::new().name(name.to_string());
            if stack > 0 {
                builder = builder.stack_size(stack);
            }
            builder.spawn(f)
        }
    }

    pub(crate) mod input {
        /// A normalized pad snapshot, independent of the title's ABI. Y is up.
        #[derive(Clone, Copy, Debug, Default, PartialEq)]
        pub struct ControllerState {
            pub buttons: u32,
            pub left_trigger: f32,
            pub right_trigger: f32,
            pub left_x: f32,
            pub left_y: f32,
            pub right_x: f32,
            pub right_y: f32,
        }
        pub const MENU: u32 = 0x1;
        pub const VIEW: u32 = 0x2;
        pub const A: u32 = 0x4;
        pub const B: u32 = 0x8;
        pub const X: u32 = 0x10;
        pub const Y: u32 = 0x20;
        pub const UP: u32 = 0x40;
        pub const DOWN: u32 = 0x80;
        pub const LEFT: u32 = 0x100;
        pub const RIGHT: u32 = 0x200;
        pub const LEFT_SHOULDER: u32 = 0x400;
        pub const RIGHT_SHOULDER: u32 = 0x800;
        pub const LEFT_STICK: u32 = 0x1000;
        pub const RIGHT_STICK: u32 = 0x2000;
    }
}

pub(crate) mod win32 {
    pub(crate) mod window {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetKeyboardState, MAPVK_VK_TO_CHAR, MapVirtualKeyW};
        use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};

        /// Whether a window of this process has the keyboard.
        pub(crate) fn focused() -> bool {
            // SAFETY: no arguments; null when no window is in front.
            let window = unsafe { GetForegroundWindow() };
            if window.is_null() {
                return false;
            }
            let mut process = 0u32;
            // SAFETY: a window handle the system just gave and a valid out pointer.
            unsafe { GetWindowThreadProcessId(window, &mut process) };
            process == std::process::id()
        }

        /// The virtual keys held now (by the last messages the calling thread's queue saw; where the caller
        /// has no queue, by the asynchronous state).
        pub(crate) fn keys_down() -> Vec<u8> {
            if !focused() {
                return Vec::new();
            }
            let mut state = [0u8; 256];
            // SAFETY: a 256-byte table, as the call wants.
            let ok = unsafe { GetKeyboardState(state.as_mut_ptr()) } != 0;
            (1u8..=254)
                .filter(|&vk| {
                    if ok && state[usize::from(vk)] & 0x80 != 0 {
                        return true;
                    }
                    // SAFETY: any virtual key may be asked about.
                    (unsafe { windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState(i32::from(vk)) } as u16) & 0x8000 != 0
                })
                .collect()
        }

        /// The upper-case letter `vk` types in the keyboard layout in use, if it types one.
        pub(crate) fn key_letter(vk: u8) -> Option<u8> {
            // SAFETY: a translation of a key code; no pointers.
            let c = unsafe { MapVirtualKeyW(u32::from(vk), MAPVK_VK_TO_CHAR) } & 0x7fff_ffff;
            u8::try_from(c).ok().map(|c| c.to_ascii_uppercase()).filter(u8::is_ascii_uppercase)
        }
    }

    pub(crate) mod thread {
        /// On the Linux host a thread needs a made-up TEB before the title's code may run on it. A Windows
        /// thread has a real one, so this is a plain thread; `Err(code)` (ended by ExitThread) cannot happen.
        pub(crate) fn spawn_with_teb<F, T>(
            class: crate::host::linux::thread::Class,
            name: &str,
            stack: usize,
            f: F,
        ) -> std::io::Result<std::thread::JoinHandle<Result<T, u32>>>
        where
            F: FnOnce() -> T + Send + 'static,
            T: Send + 'static,
        {
            crate::host::linux::thread::spawn(class, name, stack, move || Ok(f()))
        }
    }
}

pub(crate) mod probe {
    pub(crate) use std::sync::{Mutex, MutexGuard};
    /// The Linux host's profiler; there is none here.
    pub(crate) const ON: bool = false;
    /// Tells the profiler of a page of code; nothing to tell here.
    pub(crate) fn code(_at: usize, _len: usize, _kind: u32, _name: &str) {}
}
