//! Reads past Windows' file cache (`direct_reads = 1`). geneva (27 Dec 2026):
//! reads through the cache keep what they read in memory that counts as in
//! use, for as long as the file is open: 8 GB of random reads of the title's
//! archives took it from 0.36 to 3.42 GB, and closing the files gave all of
//! it back (measured apart from the title; in play it grew from 0.55 to 2.8
//! GB in 45 minutes). Such a read now goes from the disk into a buffer of
//! the reading thread and is copied from there, never straight into place:
//! the title's memory is written by this thread, as decoded data is.
//! Whatever cannot be done this
//! way (a volume that does not tell its sector size or has larger sectors,
//! a handle that cannot be opened again, any failed read) is left to the
//! caller's cached read, which then also gives the error.

use std::cell::{OnceCell, RefCell};
use std::io::{Error, ErrorKind, Result};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed};

use windows_sys::Win32::Foundation::{ERROR_HANDLE_EOF, ERROR_IO_PENDING, GENERIC_READ, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_FLAG_NO_BUFFERING, FILE_FLAG_OVERLAPPED, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    FILE_STORAGE_INFO, FileStorageInfo, GetFileInformationByHandleEx, ReOpenFile, ReadFile,
};
use windows_sys::Win32::System::IO::{GetOverlappedResult, OVERLAPPED};
use windows_sys::Win32::System::Threading::CreateEventW;

/// Offsets, lengths and addresses given to the disk are multiples of this,
/// which every sector size up to it divides.
const ALIGN: usize = 4096;
/// The most of a request served by one read of the disk.
const CHUNK: usize = 1 << 20;
/// A reading thread's buffer, and the most asked of the disk at once: a page more, for a request that begins within one.
const BUFFER: usize = CHUNK + ALIGN;
/// The failed reads after which a file is left to the cached path.
const FAILURES: u32 = 8;

#[repr(C, align(4096))]
#[derive(Clone, Copy)]
struct Page([u8; ALIGN]);

/// Bytes served past the cache, and reads left to the cached path, since the
/// last report.
static BYTES: AtomicU64 = AtomicU64::new(0);
static FELL_BACK: AtomicU64 = AtomicU64::new(0);
/// All bytes ever served so, and from which of them on each doubling is said.
static ALL: AtomicU64 = AtomicU64::new(0);
const SAID_FROM: u64 = 256 << 20;

/// Says once, in every build, whether files are read past the cache at all.
fn say_once(how: &str) {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| tracing::info!("dstorage: direct_reads: the first file {how}"));
}

/// The setting `direct_reads`; off unless asked for.
pub(super) fn enabled() -> bool {
    larp_core::config::active().direct_reads.unwrap_or(false)
}

/// A second handle on an open file, unbuffered and overlapped. Overlapped so
/// that the workers that share it do not wait for one another, as they would
/// on a synchronous handle once every read goes to the disk.
pub(super) struct Direct {
    handle: OwnedHandle,
    /// Reads that failed, those past the end not counted.
    failed: AtomicU32,
}

impl Direct {
    pub(super) fn of(file: &std::fs::File) -> Option<Direct> {
        // SAFETY: a live handle; the call makes a new one or fails.
        let handle = unsafe {
            ReOpenFile(
                file.as_raw_handle(),
                GENERIC_READ,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                FILE_FLAG_NO_BUFFERING | FILE_FLAG_OVERLAPPED,
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            let error = Error::last_os_error();
            tracing::debug!(%error, "dstorage: a file stays on cached reads (not opened again)");
            say_once("stays on cached reads: it cannot be opened again");
            return None;
        }
        // SAFETY: just opened and owned by nobody else.
        let handle = unsafe { OwnedHandle::from_raw_handle(handle) };
        let mut info = FILE_STORAGE_INFO::default();
        // SAFETY: `info` is writable and its size is the one passed.
        let asked = unsafe {
            GetFileInformationByHandleEx(
                handle.as_raw_handle(),
                FileStorageInfo,
                (&raw mut info).cast(),
                size_of::<FILE_STORAGE_INFO>() as u32,
            )
        };
        let sector = info.LogicalBytesPerSector as usize;
        if asked == 0 || !sector.is_power_of_two() || sector > ALIGN {
            tracing::debug!(sector, "dstorage: a file stays on cached reads (its sector size)");
            say_once("stays on cached reads: its sector size");
            return None;
        }
        say_once("is read past Windows' cache");
        Some(Direct {
            handle,
            failed: AtomicU32::new(0),
        })
    }

    /// Fills `out` from `at`. False: not done, and `out` may be partly
    /// written; the caller reads it through the cache.
    pub(super) fn read(&self, out: &mut [u8], at: u64) -> bool {
        // (The test flag `cached_reads`: as before, through the cache.)
        if self.failed.load(Relaxed) >= FAILURES || larp_gpu::trial::flag("cached_reads") {
            return false;
        }
        match self.read_exact_at(out, at) {
            Ok(()) => {
                let n = out.len() as u64;
                BYTES.fetch_add(n, Relaxed);
                let before = ALL.fetch_add(n, Relaxed);
                if before + n >= SAID_FROM && (before + n).ilog2() > before.max(1).ilog2() {
                    let left_to_the_cache = FELL_BACK.load(Relaxed);
                    tracing::info!(left_to_the_cache, "dstorage: {} MB read past Windows' cache", (before + n) >> 20);
                }
                true
            }
            Err(error) => {
                FELL_BACK.fetch_add(1, Relaxed);
                // Reading past the end says nothing about the handle.
                if error.kind() != ErrorKind::UnexpectedEof {
                    let failed = self.failed.fetch_add(1, Relaxed) + 1;
                    if failed == 1 || failed == FAILURES {
                        tracing::warn!(%error, failed, "dstorage: an unbuffered read failed; read through the cache (the whole file from the eighth on)");
                    }
                }
                false
            }
        }
    }

    fn read_exact_at(&self, out: &mut [u8], at: u64) -> Result<()> {
        if out.is_empty() {
            return Ok(());
        }
        if at.checked_add(out.len() as u64).is_none_or(|end| end > i64::MAX as u64) {
            return Err(ErrorKind::InvalidInput.into());
        }
        thread_local! {
            static PAGES: RefCell<Vec<Page>> = const { RefCell::new(Vec::new()) };
        }
        PAGES.with_borrow_mut(|pages| {
            if pages.is_empty() {
                pages.try_reserve_exact(BUFFER / ALIGN).map_err(|_| Error::from(ErrorKind::OutOfMemory))?;
                pages.resize(BUFFER / ALIGN, Page([0; ALIGN]));
            }
            let mut done = 0;
            while done < out.len() {
                let from = at + done as u64;
                let skip = (from % ALIGN as u64) as usize;
                let want = (out.len() - done).saturating_add(skip).min(BUFFER).next_multiple_of(ALIGN);
                // SAFETY: the buffer holds `BUFFER` writable bytes and `want`
                // is at most that.
                let got = unsafe { self.read_once(pages.as_mut_ptr().cast(), want, from - skip as u64) }?;
                let n = got.saturating_sub(skip).min(out.len() - done);
                // SAFETY: `Page` is bytes only, the buffer holds `BUFFER` of
                // them, all initialised, and `skip + n <= got <= BUFFER`.
                let buffer = unsafe { std::slice::from_raw_parts(pages.as_ptr().cast::<u8>(), BUFFER) };
                if n > 0 {
                    out[done..done + n].copy_from_slice(&buffer[skip..skip + n]);
                }
                done += n;
                // Short of what was asked: the file ended.
                if got < want && done < out.len() {
                    return Err(ErrorKind::UnexpectedEof.into());
                }
            }
            Ok(())
        })
    }

    /// One read of `len` bytes at `at`, waited for; how many came (fewer at
    /// the end of the file, none past it).
    ///
    /// # Safety
    /// `into` is valid for `len` bytes of writing; it, `len` and `at` are
    /// multiples of [`ALIGN`].
    unsafe fn read_once(&self, into: *mut u8, len: usize, at: u64) -> Result<usize> {
        thread_local! {
            static EVENT: OnceCell<Option<OwnedHandle>> = const { OnceCell::new() };
        }
        EVENT.with(|event| {
            let event = event.get_or_init(|| {
                // SAFETY: a new unnamed event with default security.
                let made = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
                // SAFETY: just made and owned by nobody else.
                (!made.is_null()).then(|| unsafe { OwnedHandle::from_raw_handle(made) })
            });
            let Some(event) = event else {
                return Err(ErrorKind::Other.into());
            };
            let mut overlapped = OVERLAPPED::default();
            overlapped.Anonymous.Anonymous.Offset = at as u32;
            overlapped.Anonymous.Anonymous.OffsetHigh = (at >> 32) as u32;
            overlapped.hEvent = event.as_raw_handle();
            let handle = self.handle.as_raw_handle();
            // SAFETY: the caller gives `into` for `len` bytes; it and
            // `overlapped` live until the read is over, which is waited for
            // below before this function returns.
            let started = unsafe { ReadFile(handle, into, len as u32, std::ptr::null_mut(), &mut overlapped) };
            if started == 0 {
                let error = Error::last_os_error();
                match error.raw_os_error().map(|e| e as u32) {
                    Some(ERROR_IO_PENDING) => {}
                    Some(ERROR_HANDLE_EOF) => return Ok(0),
                    _ => return Err(error),
                }
            }
            let mut got = 0;
            // SAFETY: the handle and the structure of the read above.
            if unsafe { GetOverlappedResult(handle, &overlapped, &mut got, 1) } == 0 {
                let error = Error::last_os_error();
                return match error.raw_os_error().map(|e| e as u32) {
                    Some(ERROR_HANDLE_EOF) => Ok(0),
                    _ => Err(error),
                };
            }
            Ok(got as usize)
        })
    }
}

/// The unbuffered reads' line of the diagnostics report.
#[cfg(feature = "diagnostics")]
pub(super) fn report() {
    let (bytes, fell_back) = (BYTES.swap(0, Relaxed), FELL_BACK.swap(0, Relaxed));
    if bytes > 0 || fell_back > 0 {
        tracing::debug!(
            "dstorage: read past Windows' cache {:.1} MB; reads left to the cached path {fell_back}",
            bytes as f64 / 1e6
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A temporary file of `len` patterned bytes, removed when dropped.
    struct Temp {
        path: std::path::PathBuf,
        bytes: Vec<u8>,
    }

    impl Temp {
        fn new(name: &str, len: usize) -> Temp {
            let path = std::env::temp_dir().join(format!("larp-direct-{}-{name}", std::process::id()));
            let bytes: Vec<u8> = (0..len).map(|i| (i * 31 + i / 4096) as u8).collect();
            std::fs::write(&path, &bytes).unwrap();
            Temp { path, bytes }
        }

        fn direct(&self) -> Direct {
            let file = std::fs::File::open(&self.path).unwrap();
            Direct::of(&file).expect("the temporary folder's volume takes unbuffered reads")
        }

        fn check(&self, direct: &Direct, at: usize, len: usize) {
            let mut out = vec![0u8; len];
            assert!(direct.read(&mut out, at as u64), "{at} + {len}");
            assert!(out == self.bytes[at..at + len], "{at} + {len}");
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.path);
        }
    }

    #[test]
    fn aligned_and_unaligned_reads_give_the_file_s_bytes_up_to_its_end() {
        let len = 3 * CHUNK + 123;
        let file = Temp::new("long", len);
        let direct = file.direct();
        for (at, n) in [(0, 1), (0, ALIGN), (1, ALIGN), (ALIGN - 1, 2), (4096, 8192), (777, 2 * CHUNK + 5), (0, len)] {
            file.check(&direct, at, n);
        }
        for n in [1, 123, 124, ALIGN + 123, CHUNK + 1] {
            file.check(&direct, len - n, n);
        }
        // Address, offset and length aligned.
        let mut pages = vec![Page([0; ALIGN]); 2];
        // SAFETY: two pages of bytes, borrowed only here.
        let out = unsafe { std::slice::from_raw_parts_mut(pages.as_mut_ptr().cast::<u8>(), 2 * ALIGN) };
        assert!(direct.read(out, ALIGN as u64));
        assert!(out[..] == file.bytes[ALIGN..3 * ALIGN]);
    }

    /// Random pieces of real files (a folder of archives in `LARP_TEST_ARCHIVES`), eight threads as in play: through
    /// the cache and past it, with the processor time of each.
    #[test]
    #[ignore = "reads some GB of the files of a folder that is named"]
    fn what_the_ways_cost_on_real_files() {
        use std::os::windows::fs::FileExt;
        use windows_sys::Win32::Foundation::FILETIME;
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
        let folder = std::env::var("LARP_TEST_ARCHIVES").expect("a folder");
        let files: Vec<(std::fs::File, u64)> = std::fs::read_dir(folder)
            .unwrap()
            .filter_map(|e| std::fs::File::open(e.ok()?.path()).ok())
            .filter_map(|f| f.metadata().ok().map(|m| m.len()).filter(|n| *n > 1 << 30).map(|n| (f, n)))
            .collect();
        assert!(!files.is_empty(), "files over 1 GB");
        let direct: Vec<Direct> = files.iter().map(|(f, _)| Direct::of(f).expect("opened again")).collect();
        let spent = || {
            let mut t = [FILETIME::default(); 4];
            let [a, b, c, d] = &mut t;
            // SAFETY: four writable times.
            unsafe { GetProcessTimes(GetCurrentProcess(), a, b, c, d) };
            [t[2], t[3]].map(|t| ((u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime)) as f64 / 1e4)
        };
        for piece in [16 << 10, 64 << 10, 256 << 10, 1 << 20] {
            for (way, past) in [("past the cache", true), ("through it", false)] {
                let (before, begun) = (spent(), std::time::Instant::now());
                const EACH: u64 = 128 << 20;
                let worst = std::sync::Mutex::new(Vec::new());
                std::thread::scope(|scope| {
                    for t in 0..8u64 {
                        let (files, direct, worst) = (&files, &direct, &worst);
                        scope.spawn(move || {
                            let mut seed = 0x9E37_79B9_7F4A_7C15u64.wrapping_mul(t + 1 + piece as u64 + u64::from(past));
                            let mut out = vec![0u8; piece];
                            let mut took = Vec::new();
                            for _ in 0..EACH / piece as u64 {
                                seed ^= seed << 13;
                                seed ^= seed >> 7;
                                seed ^= seed << 17;
                                let which = seed as usize % files.len();
                                let at = (seed >> 8) % (files[which].1 - piece as u64);
                                let one = std::time::Instant::now();
                                if past {
                                    assert!(direct[which].read(&mut out, at));
                                } else {
                                    let mut done = 0;
                                    while done < piece {
                                        done += files[which].0.seek_read(&mut out[done..], at + done as u64).unwrap();
                                    }
                                }
                                took.push(one.elapsed().as_secs_f64() * 1e3);
                            }
                            worst.lock().unwrap().extend(took);
                        });
                    }
                });
                let took = begun.elapsed().as_secs_f64();
                let after = spent();
                let mut each = worst.into_inner().unwrap();
                each.sort_by(f64::total_cmp);
                println!(
                    "{:4} KiB {way:>14}: {:6.0} MB/s, a read {:.2} ms in the middle, {:.2} the slowest hundredth; processor {:.0} ms in Windows, {:.0} in the program a GB",
                    piece >> 10, (8 * EACH) as f64 / 1e6 / took, each[each.len() / 2], each[each.len() * 99 / 100],
                    (after[0] - before[0]) / ((8 * EACH) as f64 / 1e9), (after[1] - before[1]) / ((8 * EACH) as f64 / 1e9)
                );
            }
        }
    }

    #[test]
    fn a_file_shorter_than_a_sector_and_reads_past_the_end() {
        let file = Temp::new("short", 100);
        let direct = file.direct();
        file.check(&direct, 0, 100);
        file.check(&direct, 99, 1);
        for (at, n) in [(0, 101), (100, 1), (ALIGN, 1), (1 << 30, 16)] {
            assert!(!direct.read(&mut vec![0u8; n], at as u64), "{at} + {n}");
        }
        assert!(direct.read(&mut [], 500));
        // A read past the end leaves the file on unbuffered reads.
        file.check(&direct, 0, 100);
    }

    #[test]
    fn bytes_written_through_the_cache_are_seen_and_threads_share_a_handle() {
        use std::os::windows::fs::FileExt;
        let file = Temp::new("threads", 2 * CHUNK);
        let writer = std::fs::OpenOptions::new().read(true).write(true).open(&file.path).unwrap();
        let direct = Direct::of(&writer).expect("opened again beside a writer");
        writer.seek_write(b"written later", 5000).unwrap();
        let mut out = [0u8; 13];
        assert!(direct.read(&mut out, 5000));
        assert_eq!(&out, b"written later");
        let file = &file;
        let direct = &direct;
        std::thread::scope(|scope| {
            for t in 0..8 {
                scope.spawn(move || {
                    for i in 0..50 {
                        file.check(direct, 8192 + (t * 50 + i) * 1009, 3000 + t * 700);
                    }
                });
            }
        });
    }
}
