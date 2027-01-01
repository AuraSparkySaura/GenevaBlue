//! The launcher out of the way (geneva, 1 Jan 2027), `minimise_launcher = 1`.
//!
//! A launcher's window goes on drawing behind the title. On the laptop (Arc 140T) ViceLauncher took 3.9% of the graphics chip and Windows,
//! which put its window together, another 3.7%; a picture of 4,000 to 5,000 draws took 64 to 68 ms there and 59 in a start without a
//! launcher. So its windows are minimised when the title shows its first picture: once, and only those of the program that started this
//! one, and only where its name says it is a launcher. They come back with a click in the taskbar. Nothing of it is closed or changed.

use windows::Win32::Foundation::{CloseHandle, FILETIME, HANDLE, HWND, LPARAM};
use windows::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS};
use windows::Win32::System::Threading::{GetCurrentProcessId, GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
use windows::Win32::UI::WindowsAndMessaging::{EnumWindows, GetWindowThreadProcessId, IsIconic, IsWindowVisible, SW_SHOWMINNOACTIVE, ShowWindowAsync};
use windows::core::BOOL;

/// A program that runs: its number, the one that started it, and its file's name in small letters.
#[derive(Debug, Clone, PartialEq)]
struct Running {
    id: u32,
    parent: u32,
    name: String,
}

/// Every program that runs now.
fn running() -> Vec<Running> {
    let mut all = Vec::new();
    // SAFETY: a list of the system's, read into a place of ours of the size it is told, and let go.
    unsafe {
        let Ok(list) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return all };
        let mut one = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut more = Process32FirstW(list, &mut one).is_ok();
        while more {
            let end = one.szExeFile.iter().position(|&c| c == 0).unwrap_or(one.szExeFile.len());
            let name = String::from_utf16_lossy(&one.szExeFile[..end]).to_lowercase();
            all.push(Running { id: one.th32ProcessID, parent: one.th32ParentProcessID, name });
            more = Process32NextW(list, &mut one).is_ok();
        }
        let _ = CloseHandle(list);
    }
    all
}

/// When program `id` was started.
fn started(id: u32) -> Option<u64> {
    // SAFETY: a handle that may only ask, let go here; the times go into places of ours.
    unsafe {
        let process: HANDLE = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, id).ok()?;
        let [mut made, mut ended, mut kernel, mut user] = [FILETIME::default(); 4];
        let asked = GetProcessTimes(process, &mut made, &mut ended, &mut kernel, &mut user);
        let _ = CloseHandle(process);
        asked.ok().map(|()| u64::from(made.dwHighDateTime) << 32 | u64::from(made.dwLowDateTime))
    }
}

/// The launcher that started program `own`: its parent, or that one's where this program started itself again. A number is given out again
/// after its program has ended, so a parent has to be older than its child (`started`).
fn launcher(all: &[Running], own: u32, started: impl Fn(u32) -> Option<u64>) -> Option<&Running> {
    let of = |id: u32| all.iter().find(|p| p.id == id);
    let mut child = of(own)?;
    let name = &child.name;
    for _ in 0..4 {
        let parent = of(child.parent).filter(|p| p.id != child.id)?;
        if started(parent.id)? > started(child.id)? {
            return None;
        }
        if parent.name != *name {
            return parent.name.contains("launcher").then_some(parent);
        }
        child = parent;
    }
    None
}

/// Program `id` and how many of its windows were minimised.
struct Of(u32, usize);

/// # Safety
/// `given` is the [`Of`] of [`aside`], which outlives the call.
unsafe extern "system" fn each(window: HWND, given: LPARAM) -> BOOL {
    // SAFETY: as above; plain questions about a window, and a wish left with its own thread.
    unsafe {
        let Of(id, done) = &mut *(given.0 as *mut Of);
        let mut owner = 0;
        GetWindowThreadProcessId(window, Some(&mut owner));
        if owner == *id && IsWindowVisible(window).as_bool() && !IsIconic(window).as_bool() {
            *done += usize::from(ShowWindowAsync(window, SW_SHOWMINNOACTIVE).as_bool());
        }
    }
    true.into()
}

/// Once, at the title's first picture.
pub(crate) fn aside() {
    static DONE: std::sync::Once = std::sync::Once::new();
    if larp_core::config::active().minimise_launcher != Some(true) {
        return;
    }
    DONE.call_once(|| {
        let all = running();
        // SAFETY: a number.
        let Some(found) = launcher(&all, unsafe { GetCurrentProcessId() }, started) else { return };
        let mut of = Of(found.id, 0);
        // SAFETY: `of` outlives the call, which is over when it returns.
        let asked = unsafe { EnumWindows(Some(each), LPARAM(&raw mut of as isize)) };
        tracing::info!(launcher = found.name, windows = of.1, asked = asked.is_ok(), "the launcher's window minimised (minimise_launcher)");
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(id: u32, parent: u32, name: &str) -> Running {
        Running { id, parent, name: name.to_owned() }
    }

    #[test]
    fn only_a_launcher_that_started_this_program_is_found() {
        let all = [p(4, 0, "system"), p(10, 4, "explorer.exe"), p(20, 10, "vicelauncher.exe"), p(30, 20, "geneva.exe"), p(31, 30, "geneva.exe"), p(40, 10, "geneva.exe")];
        let age = |id: u32| Some(u64::from(id));
        assert_eq!(launcher(&all, 30, age).map(|p| p.id), Some(20));
        // Started again by itself.
        assert_eq!(launcher(&all, 31, age).map(|p| p.id), Some(20));
        // By a double click, by nobody that still runs, and by a program that got a dead parent's number.
        assert_eq!(launcher(&all, 40, age), None);
        assert_eq!(launcher(&[p(30, 20, "geneva.exe")], 30, age), None);
        assert_eq!(launcher(&all, 30, |id| Some(u64::from(100 - id))), None);
        assert_eq!(launcher(&all, 30, |_| None), None);
    }

    #[test]
    fn this_program_is_among_those_that_run_and_has_a_start() {
        let own = std::process::id();
        let all = running();
        let this = all.iter().find(|p| p.id == own).expect("this program");
        assert!(this.name.ends_with(".exe") && started(own).is_some());
        if let (Some(parent), Some(now)) = (started(this.parent), started(own)) {
            assert!(parent <= now);
        }
    }
}
