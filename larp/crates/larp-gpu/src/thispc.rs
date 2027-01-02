//! geneva (2 Jan 2027): what a log says of the PC it comes from, for whoever reads it elsewhere: the card's driver, and what of
//! Windows decides how long a card may stand and who runs its work. Nothing of the person: no names of the PC or of its user.

use windows::Win32::Graphics::Dxgi::{IDXGIAdapter1, IDXGIDevice};
use windows::core::Interface;
use windows_sys::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RRF_RT_REG_SZ, RegGetValueW};

/// The driver of an Intel card that everything here was measured with.
const MEASURED: [u16; 4] = [32, 0, 101, 9261];

/// What [`said`] tells of the card's driver.
static CARD: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// How the driver builds the programs it is given (`background_work = off`): in full before they are used, or, where Windows refused
/// that because its developer mode is off, quickly first and in full beside the title.
static IN_FULL: std::sync::OnceLock<bool> = std::sync::OnceLock::new();

/// Notes what `SetBackgroundProcessingMode` answered, for [`said`].
pub(crate) fn builds(in_full: bool) {
    let _ = IN_FULL.set(in_full);
}

/// Windows refused to have every program built in full before it is used.
pub(crate) fn builds_quickly() -> bool {
    IN_FULL.get() == Some(&false)
}

/// Notes `adapter`'s driver and who runs the card's queues, for [`said`].
pub(crate) fn seen(adapter: &IDXGIAdapter1) {
    let driver = match driver(adapter) {
        Some(d) if intels(adapter) && older(d) => format!("{}, OLDER than the {} that geneva was made with", text(d), text(MEASURED)),
        Some(d) => text(d),
        None => "not said".to_owned(),
    };
    let queues = match schedules_itself(adapter) {
        Some(true) => "the card itself (hardware scheduling is on)",
        Some(false) => "Windows (hardware scheduling is off or not there)",
        None => "not said",
    };
    let _ = CARD.set(format!("the card's driver: {driver}; its queues are run by: {queues}"));
}

fn intels(adapter: &IDXGIAdapter1) -> bool {
    // SAFETY: a plain query.
    unsafe { adapter.GetDesc1() }.is_ok_and(|d| d.VendorId == 0x8086)
}

/// Whether the card keeps the schedule of its queues itself: waits between them are then its own matter and not Windows'.
fn schedules_itself(adapter: &IDXGIAdapter1) -> Option<bool> {
    use windows_sys::Wdk::Graphics::Direct3D::*;
    // SAFETY: a plain query.
    let luid = unsafe { adapter.GetDesc1() }.ok()?.AdapterLuid;
    let luid = windows_sys::Win32::Foundation::LUID { LowPart: luid.LowPart, HighPart: luid.HighPart };
    let (mut open, mut caps) = (D3DKMT_OPENADAPTERFROMLUID { AdapterLuid: luid, hAdapter: 0 }, 0u32);
    // SAFETY: a card opened here and closed again; the answer is the number it goes into.
    unsafe {
        if D3DKMTOpenAdapterFromLuid(&mut open) != 0 {
            return None;
        }
        let mut ask = D3DKMT_QUERYADAPTERINFO {
            hAdapter: open.hAdapter,
            Type: KMTQAITYPE_WDDM_2_7_CAPS,
            pPrivateDriverData: (&raw mut caps).cast(),
            PrivateDriverDataSize: size_of::<u32>() as u32,
        };
        let asked = D3DKMTQueryAdapterInfo(&mut ask) == 0;
        D3DKMTCloseAdapter(&D3DKMT_CLOSEADAPTER { hAdapter: open.hAdapter });
        // (Bit 0: it could; bit 1: it does.)
        asked.then_some(caps & 2 != 0)
    }
}

/// The version of `adapter`'s driver, as Windows shows it.
fn driver(adapter: &IDXGIAdapter1) -> Option<[u16; 4]> {
    // SAFETY: a plain query.
    let version = unsafe { adapter.CheckInterfaceSupport(&IDXGIDevice::IID) }.ok()? as u64;
    Some([48, 32, 16, 0].map(|shift| (version >> shift) as u16))
}

fn text(version: [u16; 4]) -> String {
    version.map(|n| n.to_string()).join(".")
}

/// Whether `version` of Intel's driver is older than the one measured with. (The last two numbers count on; those before them name
/// the kind of driver.)
fn older(version: [u16; 4]) -> bool {
    version[2..] < MEASURED[2..]
}

fn value(key: &str, name: &str, kind: u32, into: &mut [u8]) -> Option<usize> {
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let (key, name, mut bytes) = (wide(key), wide(name), into.len() as u32);
    // SAFETY: terminated strings and a buffer of `bytes` bytes.
    let status = unsafe {
        RegGetValueW(HKEY_LOCAL_MACHINE, key.as_ptr(), name.as_ptr(), kind, std::ptr::null_mut(), into.as_mut_ptr().cast(), &mut bytes)
    };
    (status == 0).then_some(bytes as usize)
}

fn number(key: &str, name: &str) -> Option<u32> {
    let mut bytes = [0; 4];
    (value(key, name, RRF_RT_REG_DWORD, &mut bytes)? == 4).then(|| u32::from_le_bytes(bytes))
}

fn words(key: &str, name: &str) -> Option<String> {
    let mut bytes = [0; 512];
    let len = value(key, name, RRF_RT_REG_SZ, &mut bytes)?;
    let units: Vec<u16> = bytes[..len].chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).take_while(|&u| u != 0).collect();
    Some(String::from_utf16_lossy(&units).trim().to_owned())
}

/// The memory there is, and how much more can be promised now: (MB in the PC, MB that may be promised in all, MB free, MB left to
/// promise).
pub(crate) fn memory() -> [u64; 4] {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut m = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    // SAFETY: a struct of the length it names.
    unsafe { GlobalMemoryStatusEx(&mut m) };
    [m.ullTotalPhys, m.ullTotalPageFile, m.ullAvailPhys, m.ullAvailPageFile].map(|b| b >> 20)
}

/// One line, beside the one that names the card.
pub(crate) fn said() -> String {
    const CARDS: &str = r"SYSTEM\CurrentControlSet\Control\GraphicsDrivers";
    const WINDOWS: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";
    let or = |n: Option<u32>, none: &str| n.map_or_else(|| none.to_owned(), |n| n.to_string());
    let [all, promise, free, left] = memory();
    format!(
        "{}, {} processors; Windows {}.{}; {all} MB of memory ({free} free), {promise} MB may be promised ({left} left); a card that \
         stands is taken back after {} s (TdrDelay), {} s in its driver (TdrDdiDelay), level {} (TdrLevel); {}; it builds a program {}",
        words(r"HARDWARE\DESCRIPTION\System\CentralProcessor\0", "ProcessorNameString").unwrap_or_else(|| "a processor without a name".into()),
        std::thread::available_parallelism().map_or(0, |n| n.get()),
        words(WINDOWS, "CurrentBuildNumber").unwrap_or_else(|| "?".into()),
        or(number(WINDOWS, "UBR"), "?"),
        or(number(CARDS, "TdrDelay"), "2"),
        or(number(CARDS, "TdrDdiDelay"), "5"),
        or(number(CARDS, "TdrLevel"), "3"),
        CARD.get().map_or("the card's driver: not asked", String::as_str),
        match IN_FULL.get() {
            Some(true) => "in full before it is used (Windows' developer mode is on)",
            Some(false) => "QUICKLY FIRST, and in full beside the title (Windows' developer mode is off)",
            None => "as it likes (background_work is not off)",
        },
    )
}

/// How busy each part of the card was with this program during a second, by Windows' own counters, as the Task Manager shows them: a
/// card that waits is at 0, one in a program that does not end at 100. Takes that second.
pub(crate) fn busy() -> Option<String> {
    use windows_sys::Win32::System::Performance::*;
    let path = format!("\\GPU Engine(pid_{}_*)\\Utilization Percentage\0", std::process::id());
    let path: Vec<u16> = path.encode_utf16().collect();
    let (mut query, mut counter) = (std::ptr::null_mut(), std::ptr::null_mut());
    let mut found: Vec<(String, f64)> = Vec::new();
    // SAFETY: a query of our own, closed below; its answer goes into memory of the size it names, aligned for it, and the names it
    // points to lie in the same memory.
    unsafe {
        if PdhOpenQueryW(std::ptr::null(), 0, &mut query) != 0 {
            return None;
        }
        let asked = PdhAddEnglishCounterW(query, path.as_ptr(), 0, &mut counter) == 0 && PdhCollectQueryData(query) == 0;
        if asked {
            std::thread::sleep(std::time::Duration::from_secs(1));
            let (mut bytes, mut items) = (0, 0);
            if PdhCollectQueryData(query) == 0
                && PdhGetFormattedCounterArrayW(counter, PDH_FMT_DOUBLE, &mut bytes, &mut items, std::ptr::null_mut()) == PDH_MORE_DATA
            {
                let mut room = vec![0u64; (bytes as usize).div_ceil(8)];
                let first = room.as_mut_ptr().cast::<PDH_FMT_COUNTERVALUE_ITEM_W>();
                if PdhGetFormattedCounterArrayW(counter, PDH_FMT_DOUBLE, &mut bytes, &mut items, first) == 0 {
                    for item in std::slice::from_raw_parts(first, items as usize) {
                        let name = windows::core::PCWSTR(item.szName).to_string().unwrap_or_default();
                        found.push((kind(&name).to_owned(), item.FmtValue.Anonymous.doubleValue));
                    }
                }
            }
        }
        PdhCloseQuery(query);
    }
    asked_of(found)
}

/// `pid_1234_luid_0x00000000_0x0000D3B7_phys_0_eng_0_engtype_3D`: `3D`.
fn kind(instance: &str) -> &str {
    instance.rsplit_once("engtype_").map_or(instance, |(_, kind)| kind)
}

/// The parts of one kind together, the busiest first.
fn asked_of(mut found: Vec<(String, f64)>) -> Option<String> {
    found.sort_by(|a, b| a.0.cmp(&b.0));
    let mut kinds: Vec<(String, f64)> =
        found.chunk_by(|a, b| a.0 == b.0).map(|same| (same[0].0.clone(), same.iter().map(|s| s.1).sum())).collect();
    kinds.sort_by(|a, b| b.1.total_cmp(&a.1));
    (!kinds.is_empty()).then(|| kinds.iter().map(|(name, percent)| format!("{name} {percent:.0}%")).collect::<Vec<_>>().join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_driver_s_version_is_told_from_an_older_one() {
        assert!(!older(MEASURED) && !older([32, 0, 101, 9300]) && !older([32, 0, 102, 1]));
        assert!(older([32, 0, 101, 8860]) && older([31, 0, 101, 5590]));
        assert_eq!(text(MEASURED), "32.0.101.9261");
    }

    #[test]
    fn the_parts_of_a_card_are_told_by_their_kind() {
        assert_eq!(kind("pid_1234_luid_0x00000000_0x0000D3B7_phys_0_eng_0_engtype_3D"), "3D");
        let found = [("Copy", 1.0), ("3D", 60.0), ("3D", 39.6)].map(|(n, p)| (n.to_owned(), p));
        assert_eq!(asked_of(found.to_vec()).as_deref(), Some("3D 100%, Copy 1%"));
        assert_eq!(asked_of(Vec::new()), None);
    }

    /// The cards of this PC answer, whatever they are.
    #[test]
    fn every_card_says_its_driver_and_who_runs_its_queues() {
        use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1};
        // SAFETY: plain queries.
        let Ok(factory) = (unsafe { CreateDXGIFactory1::<IDXGIFactory1>() }) else { return };
        // SAFETY: as above.
        for adapter in (0..).map_while(|n| unsafe { factory.EnumAdapters1(n) }.ok()) {
            assert!(driver(&adapter).is_some_and(|d| d != [0; 4]) && schedules_itself(&adapter).is_some());
        }
    }

    /// Whatever this PC has, it is said, and nothing of whose it is.
    #[test]
    fn the_line_names_the_pc_and_not_its_owner() {
        let said = said();
        assert!(said.contains(" processors; Windows ") && said.contains("TdrDelay"), "{said}");
        for name in ["USERNAME", "COMPUTERNAME"] {
            if let Ok(name) = std::env::var(name).map(|n| n.to_lowercase()).as_deref()
                && name.len() > 2
            {
                assert!(!said.to_lowercase().contains(name));
            }
        }
    }
}
