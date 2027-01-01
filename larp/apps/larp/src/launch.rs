//! A start by a launcher, or by a double click.
//!
//! `scripts/play.ps1` looks after the starts it makes itself (they name their settings with
//! `--config`). For any other start nobody does, so the program does: it finds the title, takes the
//! folders a launcher hands over, gives a first start what play.ps1 gives it, keeps a log and a
//! compile journal under `reports`, and says in a window what keeps the title from starting, since
//! a launcher may show no console.

use crate::{Cli, Command, Console, Unimplemented};
use anyhow::{Context, Result};
use larp_core::config::player::{self, Choices};
use larp_core::config::{Profile, beside_the_program};
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// The title's program in the folder of a copy.
const TITLE: &str = "game_scarlett_master.exe";
/// Beside the program: the title's place, chosen once.
const CHOSEN: &str = "game-path.txt";
/// Compiles side by side: with 10 to 12 the driver's compiler ended two runs.
const WORKERS: usize = 6;
/// The program's name while it only makes pipelines.
const BUILDER: &str = "geneva-build.exe";
/// What a ready folder holds beside `settings.ini`.
const NEEDED: [&str; 7] = [
    r"D3D12\D3D12Core.dll",
    r"xess\libxess.dll",
    r"lists\used-draws.txt",
    r"lists\used-compute.txt",
    r"lists\forms.txt",
    r"shaders\replace",
    r"shaders\second",
];
/// ... and for the pictures between the title's own (`frame_generator = xess`).
const NEEDED_BETWEEN: [&str; 2] = [r"xess\libxess_fg.dll", r"xess\libxell.dll"];
/// What long runs before this one used, for a cache that has none yet: compiled behind the loading
/// screen and not at its first use in a street.
const KNOWN: [(&str, &str); 3] = [
    ("used-compute.txt", "used-compute.txt"),
    ("drawn.txt", "drawn-pipelines.txt"),
    ("quads.txt", "quad-pipelines.txt"),
];

/// Why nothing was started, where a window has said it already.
#[derive(Debug)]
pub struct Told(&'static str);

impl std::fmt::Display for Told {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for Told {}

/// The player closed the settings window in place of a start.
#[derive(Debug)]
pub struct Closed;

impl std::fmt::Display for Closed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("not started: the settings window was closed")
    }
}

impl std::error::Error for Closed {}

/// What was decided before there was a log to say it in.
static NOTES: Mutex<Vec<String>> = Mutex::new(Vec::new());

pub fn note(what: String) {
    NOTES.lock().unwrap_or_else(|e| e.into_inner()).push(what);
}

pub fn say_notes() {
    for what in std::mem::take(&mut *NOTES.lock().unwrap_or_else(|e| e.into_inner())) {
        tracing::warn!("start: {what}");
    }
}

/// Whether the title is to be started and no start script looks after it.
pub fn alone(cli: &Cli) -> bool {
    cli.config.is_none() && matches!(cli.command, None | Some(Command::Run { execute: true, .. }))
}

/// A command line the program does not understand, from a launcher that shows no console: said in a window as well.
pub fn not_understood(why: &clap::Error) {
    let mut words = std::env::args().skip(1);
    if why.use_stderr() && words.next().is_some_and(|w| w == "run") && words.any(|w| w == "--execute") && !window::has_a_console() {
        window::say(&format!("The launcher starts geneva in a way it does not know.\n\n{why}"));
    }
}

/// The title's program: `given` itself, or the one in the folder `given`.
pub fn title_file(given: &Path) -> PathBuf {
    if !given.is_dir() {
        return given.to_owned();
    }
    let inside = given.join("game").join(TITLE);
    if inside.is_file() { inside } else { given.join(TITLE) }
}

/// Where the title may lie, best first: the folder a launcher hands over, the one the settings name, the
/// one chosen before, and the places of launchers that keep the title beside the program.
fn places(handed_over: Option<OsString>, settings: Option<PathBuf>, here: &Path) -> Vec<PathBuf> {
    let chosen = std::fs::read_to_string(here.join(CHOSEN)).ok();
    let chosen = chosen.map(|s| s.trim_start_matches('\u{feff}').lines().next().unwrap_or("").trim().to_owned());
    [handed_over.map(PathBuf::from), settings, chosen.map(PathBuf::from)]
        .into_iter()
        .flatten()
        .filter(|p| !p.as_os_str().is_empty())
        .chain([here.join("game"), here.join("..").join("game")])
        .map(|p| title_file(&p))
        .collect()
}

/// A start without any command: `run <the title> --execute`.
pub fn command(profile: &Profile) -> Result<Command> {
    let here = beside_the_program("")?;
    ready(&here)?;
    let found = places(std::env::var_os("VICTORY_GAME_DIR"), profile.game_dir.clone(), &here).into_iter().find(|p| p.is_file());
    let exe = match found {
        Some(exe) => exe,
        None => {
            let exe = window::choose_title(TITLE).context("no title was chosen")?;
            // (A folder that cannot be written to: asked again next time.)
            if let Err(e) = std::fs::write(here.join(CHOSEN), exe.display().to_string()) {
                note(format!("{CHOSEN} could not be written: {e}"));
            }
            exe
        }
    };
    larp_core::config::start_again_with(vec!["run".into(), exe.clone().into(), "--execute".into()]);
    Ok(Command::Run {
        exe,
        unimplemented: Unimplemented::Trap,
        strict: false,
        execute: true,
        console: None,
        stream_budget: None,
        card_budget: None,
        title_args: Vec::new(),
    })
}

/// The console of the settings, where they name one: the lists, the memory settings and the compiled
/// pipelines are made for it, and a launcher sends one of its own.
pub fn console_of_the_settings(asked: &mut Option<Console>, profile: &Profile) {
    if profile.console.is_some() && asked.is_some() {
        note("the console model on the command line is left aside: settings.ini names one".to_owned());
        *asked = None;
    }
}

/// The look over the saved pipelines started by [`look_over`]: with the launcher's folders, and as many compiles side by side as a run.
pub fn prepare_the_look(profile: &mut Profile) {
    handed_over(profile, |name| std::env::var_os(name));
    profile.pipeline_workers.get_or_insert(WORKERS);
}

/// Before a later start: the saved pipelines looked over, as play.ps1 does before the starts it makes. The second start makes the quicker
/// forms of the mesh pipelines there, which no run makes itself (about 2 minutes on an Arc 140T, in a window that says so); after that it
/// takes seconds. Under a name of its own: the driver keeps a file for each program name and loads all of it at every start.
fn look_over(here: &Path, profile: &Profile, stamp: &str) {
    if !profile.cache_dir.as_ref().is_some_and(|c| c.join("pipelines").join("created-pipelines.bin").is_file()) {
        return; // The first start writes down what there is.
    }
    let done = std::env::current_exe()
        .and_then(|exe| std::fs::copy(exe, here.join(BUILDER)))
        .and_then(|_| window::look(here, &format!("{BUILDER} load-listed --ask 0 --refresh 0 --plain lists\\used-draws.txt > CON 2> reports\\{stamp}\\look.log")));
    note(match done {
        Ok(true) => "the saved pipelines were looked over before this start".to_owned(),
        Ok(false) => format!("the look over the saved pipelines did not end well: reports\\{stamp}\\look.log"),
        Err(e) => format!("the saved pipelines were not looked over: {e}"),
    });
}

/// The folders a launcher hands over: it may delete the program's own folder at an update. The cache goes into a
/// folder of our own there, since other builds may use the same one.
fn handed_over(profile: &mut Profile, of: impl Fn(&str) -> Option<OsString>) {
    let dir = |name: &str| of(name).filter(|v| !v.is_empty()).map(PathBuf::from);
    if let Some(data) = dir("VICTORY_DATA_DIR") {
        note(format!("saves are kept in {} (the launcher's folder)", data.display()));
        profile.data_dir = Some(data);
    }
    if let Some(cache) = dir("VICTORY_CACHE_DIR") {
        let cache = if cache.file_name() == Some(OsStr::new("geneva")) { cache } else { cache.join("geneva") };
        note(format!("compiled shaders are kept in {} (the launcher's folder)", cache.display()));
        profile.cache_dir = Some(cache);
    }
}

/// Whether this is a ready folder. One without its settings is refused: the card would be driven without what keeps it from hanging.
fn ready(here: &Path) -> Result<bool> {
    let whole = here.join("settings.ini").is_file();
    // (Started from within the zip, or copied alone, the program has nothing beside it. A build of one's own is called larp.exe.)
    let released = std::env::current_exe().is_ok_and(|p| p.file_stem().is_some_and(|n| n.eq_ignore_ascii_case("geneva")));
    anyhow::ensure!(
        whole || !released && !here.join("lists").is_dir(),
        "Missing: settings.ini. Unzip the whole package into a folder of its own and start geneva there."
    );
    Ok(whole)
}

/// What the player changed goes into the settings: from the file beside the saves, and with `before_a_start` from the window that comes
/// before one. Whether that window was there.
pub fn the_player_s(profile: &mut Profile, before_a_start: bool) -> Result<bool> {
    let saves = profile.data_dir.clone().map_or_else(|| beside_the_program(""), Ok)?;
    let file = saves.join(player::FILE);
    let (mut choices, unknown) = Choices::read(profile, &file);
    unknown.into_iter().for_each(note);
    let shows = before_a_start && (choices.ask || window::settings_asked_for());
    if shows {
        let was = choices.clone();
        match window::settings(&mut choices, true, left_by_the_last_run(profile).map(|l| l.row)) {
            Ok(go) => {
                if let Err(e) = keep(&was, &choices, &file) {
                    window::say(&format!("{e:#}\n\nWhat you changed counts for this start only."));
                }
                if !go {
                    return Err(Closed.into());
                }
            }
            // (Nothing was changed then: the start goes on.)
            Err(e) => note(format!("no settings window: {e:#}")),
        }
    }
    choices.apply(profile)?;
    if choices.changed() {
        note(format!("changed by the player: {}", choices.says().join(", ")));
    }
    player::install(choices, Some(file));
    Ok(shows)
}

/// Writes what is not as it `was`.
fn keep(was: &Choices, choices: &Choices, file: &Path) -> Result<()> {
    if was == choices {
        return Ok(());
    }
    choices.write(file).with_context(|| format!("{} could not be written", file.display()))
}

/// Before `geneva settings` where no script hands over the settings.
pub fn prepare_the_window(profile: &mut Profile) -> Result<()> {
    handed_over(profile, |name| std::env::var_os(name));
    ready(&beside_the_program("")?).map(drop)
}

/// `geneva settings`: the window by itself, or for a start script that goes on when this ends well.
pub fn settings(before_a_start: bool) -> Result<()> {
    let Some((mut choices, Some(file))) = player::ours().clone() else { anyhow::bail!("there are no settings to change") };
    if before_a_start && !choices.ask && !window::settings_asked_for() {
        return Ok(());
    }
    let was = choices.clone();
    let left = left_by_the_last_run(larp_core::config::active()).map(|l| l.row);
    let go = window::settings(&mut choices, before_a_start, left)?;
    keep(&was, &choices, &file)?;
    if before_a_start && !go {
        std::process::exit(3);
    }
    Ok(())
}

/// Whether no other run writes the same saves: this one says so from now on until its process ends. (Asked in the process of a title that
/// started itself again as well, which so goes on saying it when the one before ends.)
pub fn only_run(profile: &Profile) -> Result<bool> {
    let here = beside_the_program("")?;
    let saves = profile.data_dir.as_deref().unwrap_or(&here);
    // (A folder goes by one name, however it was written, only once it is there.)
    let _ = std::fs::create_dir_all(saves);
    let saves = std::fs::canonicalize(saves).unwrap_or_else(|_| saves.to_owned()).display().to_string().to_lowercase();
    let name = saves.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3));
    Ok(window::only_one(&format!("Local\\geneva-{name:016x}")))
}

/// Before the settings are fixed: what play.ps1 does for the starts it makes.
pub fn prepare(profile: &mut Profile, switches: usize) -> Result<()> {
    let here = beside_the_program("")?;
    handed_over(profile, |name| std::env::var_os(name));
    if switches > 0 {
        note(format!("{switches} variables of other builds are set and not read: settings come from settings.ini"));
    }
    profile.pipeline_workers.get_or_insert(WORKERS);
    // Not a ready folder (a build of one's own, started from where it was built): nothing to look for.
    if !ready(&here)? {
        return the_player_s(profile, false).map(drop);
    }
    // Two would write the same saves and the same compiled shaders.
    let only = only_run(profile)?;
    // (In the process a title that starts itself again runs in, the one before is still on its way out and holds its memory.)
    let first = larp_core::config::previous().is_none();
    if first && !only {
        window::say(
            "geneva is running already, or the run before has not quite ended.\n\nA first start shows its loading screen for \
             10 minutes or more while it compiles: let it work. If no window is there, end geneva.exe in the Task Manager.",
        );
        return Err(Told("not started: geneva is running already").into());
    }
    let shown = the_player_s(profile, first)?;
    let between = profile.frame_generator.as_deref() == Some("xess");
    let mut needed = NEEDED.iter().chain(NEEDED_BETWEEN.iter().filter(|_| between));
    if let Some(missing) = needed.find(|f| !here.join(f).exists()) {
        anyhow::bail!("Missing: {missing}. Unzip the whole package again into a folder of its own.");
    }
    if let Some(cache) = &profile.cache_dir {
        let pipelines = cache.join("pipelines");
        std::fs::create_dir_all(&pipelines).with_context(|| format!("creating {}", pipelines.display()))?;
        for (list, name) in KNOWN {
            let (from, to) = (here.join("lists").join(list), pipelines.join(name));
            if from.is_file() && !to.exists() {
                std::fs::copy(&from, &to).with_context(|| format!("writing {}", to.display()))?;
            }
        }
    }
    if first {
        let wanted = profile.free_memory_wanted.unwrap_or(18);
        let free = window::free_memory_gb();
        if free < wanted as f64
            && !window::ask(&format!(
                "Only {free:.1} GB of memory is free. {wanted} GB are wanted (free_memory_wanted in settings.ini).\n\n\
                 Close the browser and other large programs first, or the title may stutter or stop.\n\nStart it anyway?"
            ))
        {
            return Err(Told("not started: too little free memory").into());
        }
        // (The settings window said it itself.)
        if !shown
            && after_an_unfinished_setup(profile, window::ask)
            && let Err(e) = player::change(|c| c.pick_named("frame_generation", "Off"))
        {
            note(format!("that is not kept for the next start: {e}"));
        }
    }
    let stamp = window::stamp();
    // (Beside the program whatever a launcher hands over: `play.cmd report` packs them there.)
    let out = here.join("reports").join(&stamp);
    std::fs::create_dir_all(&out).with_context(|| format!("creating {}", out.display()))?;
    if first {
        look_over(&here, profile, &stamp);
    }
    // (For whoever helps with this run later; a run without them is no worse.)
    let _ = std::fs::copy(here.join("settings.ini"), out.join("settings.txt"));
    if let Some((_, Some(file))) = &*player::ours() {
        let _ = std::fs::copy(file, out.join(player::FILE));
    }
    profile.compile_journal.get_or_insert_with(|| out.join("compile-journal.txt"));
    if window::is_read() {
        return Ok(());
    }
    larp_core::errln!("geneva: the log of this run is {}", out.join("play.log").display());
    window::keep_a_log(&out.join("play.log"))
}

/// What the player is told and asked after a run that went wrong at Intel's frame generation.
#[derive(Clone, Copy, PartialEq, Debug)]
struct Left {
    /// In the settings' window, at its row.
    row: &'static str,
    /// Where that window does not come.
    question: &'static str,
}

/// It ended while that was being set up: it was closed, or stopped there.
const IN_THE_SETUP: Left = Left {
    row: "The last start ended while this was still being set up. Leave it on to try again, or choose Off.",
    question: "The last start ended while Intel's frame generation was still being set up.\n\nThat happens once on a PC and takes from half a \
         minute to a few minutes. The window shows how long it has been at it.\n\nTry again?\n\nYes: set it up. After 3 minutes the game starts \
         without it.\nNo: leave frame generation out. To have it back, hold Shift while geneva starts: that opens its settings.",
};
/// It stood still for good when that made its first pictures (`larp_gpu::xefg`).
const AT_ITS_FIRST_PICTURES: Left = Left {
    row: "The last start stood still when this made its first pictures. Choose Off to go without it, or leave it on to try again.",
    question: "The last start stood still when Intel's frame generation made its first pictures.\n\nTry it again?\n\nYes: start with it.\nNo: \
         leave frame generation out. To have it back, hold Shift while geneva starts: that opens its settings.",
};

/// What the run before this one left behind of that, if anything.
fn left_by_the_last_run(profile: &Profile) -> Option<Left> {
    let said = std::fs::read(larp_core::config::unfinished_setup(profile.cache_dir.as_deref()?)).ok()?;
    Some(if said.starts_with(larp_core::config::STOOD_STILL.as_bytes()) { AT_ITS_FIRST_PICTURES } else { IN_THE_SETUP })
}

/// After such a run the player says whether to set it up again, where no window with the settings comes. Whether it is left out now.
fn after_an_unfinished_setup(profile: &mut Profile, ask: impl Fn(&str) -> bool) -> bool {
    let wants = profile.frame_generator.as_deref().is_some_and(|g| matches!(g, "xess" | "3"));
    let Some(left) = left_by_the_last_run(profile).filter(|_| wants) else { return false };
    let again = ask(left.question);
    if !again {
        note("without Intel's frame generation: it went wrong last time, and it was not wanted again".to_owned());
        profile.frame_generator = None;
        profile.frame_generation = None;
    }
    !again
}

/// The title's program is not the one this version was made for: whether to go on.
pub fn go_on_with_another_version() -> bool {
    window::ask(&format!(
        "This copy is not the version geneva was made for ({}). It may not start, or go wrong in odd ways.\n\nStart it anyway?",
        larp_game::KNOWN_BUILDS.first().map_or("?", |b| b.label)
    ))
}

pub use window::say;

#[cfg(windows)]
mod window {
    use std::path::{Path, PathBuf};
    use windows_sys::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError, SYSTEMTIME};
    use windows_sys::Win32::Storage::FileSystem::{FILE_TYPE_DISK, FILE_TYPE_PIPE, GetFileType};
    use windows_sys::Win32::System::Console::{GetConsoleWindow, GetStdHandle, STD_ERROR_HANDLE, STD_OUTPUT_HANDLE, SetStdHandle};
    use windows_sys::Win32::System::SystemInformation::{GetLocalTime, GlobalMemoryStatusEx, MEMORYSTATUSEX};
    use windows_sys::Win32::System::Threading::CreateMutexW;
    use windows_sys::Win32::UI::Controls::Dialogs::{GetOpenFileNameW, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR, OFN_PATHMUSTEXIST, OPENFILENAMEW};
    use windows_sys::Win32::UI::WindowsAndMessaging::{IDYES, MB_ICONWARNING, MB_OK, MB_SETFOREGROUND, MB_YESNO, MessageBoxW};

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain([0]).collect()
    }

    fn message(text: &str, kind: u32) -> i32 {
        let (text, title) = (wide(text), wide("geneva"));
        // SAFETY: two texts that end in 0; no window it belongs to.
        unsafe { MessageBoxW(std::ptr::null_mut(), text.as_ptr(), title.as_ptr(), kind | MB_ICONWARNING | MB_SETFOREGROUND) }
    }

    pub fn say(text: &str) {
        message(text, MB_OK);
    }

    pub fn settings(choices: &mut super::Choices, before_a_start: bool, left: Option<&'static str>) -> anyhow::Result<bool> {
        use crate::panel::{For, show};
        show(choices, if before_a_start { For::AStart } else { For::Itself }, left)
    }

    pub use crate::panel::asked_for as settings_asked_for;

    pub fn ask(text: &str) -> bool {
        message(text, MB_YESNO) == IDYES
    }

    pub fn choose_title(name: &str) -> Option<PathBuf> {
        use std::os::windows::ffi::OsStringExt;
        let filter: Vec<u16> = format!("{name}\0{name}\0\0").encode_utf16().collect();
        let title = wide(&format!("Your own copy: choose {name}"));
        let mut file = vec![0u16; 32_768];
        let mut ask = OPENFILENAMEW {
            lStructSize: size_of::<OPENFILENAMEW>() as u32,
            lpstrFilter: filter.as_ptr(),
            lpstrFile: file.as_mut_ptr(),
            nMaxFile: file.len() as u32,
            lpstrTitle: title.as_ptr(),
            Flags: OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR,
            ..Default::default()
        };
        // SAFETY: every pointer is to memory that outlives the call.
        let chosen = unsafe { GetOpenFileNameW(&mut ask) } != 0;
        let end = file.iter().position(|&c| c == 0).unwrap_or(0);
        (chosen && end > 0).then(|| PathBuf::from(std::ffi::OsString::from_wide(&file[..end])))
    }

    pub fn free_memory_gb() -> f64 {
        let mut m = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
        // SAFETY: a structure that says its size.
        if unsafe { GlobalMemoryStatusEx(&mut m) } == 0 { f64::MAX } else { m.ullAvailPhys as f64 / (1u64 << 30) as f64 }
    }

    /// The local time as a folder's name: 20261231-235959.
    pub fn stamp() -> String {
        let mut t = SYSTEMTIME::default();
        // SAFETY: only writes the time.
        unsafe { GetLocalTime(&mut t) };
        format!("{:04}{:02}{:02}-{:02}{:02}{:02}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond)
    }

    /// Whether no other process goes by `name`, from now on until this one ends.
    pub fn only_one(name: &str) -> bool {
        let name = wide(name);
        // SAFETY: a name that ends in 0. (The handle stays open on purpose.)
        let mine = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
        // SAFETY: asks about the call before.
        mine.is_null() || unsafe { GetLastError() } != ERROR_ALREADY_EXISTS
    }

    pub fn has_a_console() -> bool {
        // SAFETY: only asks.
        !unsafe { GetConsoleWindow() }.is_null()
    }

    /// Whether what the program says is read by a launcher (a pipe) or goes into a file already.
    pub fn is_read() -> bool {
        // SAFETY: asks what kind of thing the handle is.
        matches!(unsafe { GetFileType(GetStdHandle(STD_ERROR_HANDLE)) }, FILE_TYPE_DISK | FILE_TYPE_PIPE)
    }

    /// Runs `what` in `here` in a console window of its own and waits for it; whether it ended well.
    pub fn look(here: &Path, what: &str) -> std::io::Result<bool> {
        use std::os::windows::process::CommandExt;
        const NEW_CONSOLE_BELOW_NORMAL: u32 = 0x10 | 0x4000;
        let said = "title geneva & (echo. & echo   geneva makes the shaders for your card before the title opens: & echo   about 2 minutes at the \
                    second start, seconds after that. & echo   Leave this window open, it closes by itself. & echo.) > CON";
        // (Every name is one in the folder it runs in: no folder of the player's stands in the line.)
        let done = std::process::Command::new("cmd.exe")
            .current_dir(here)
            .raw_arg(format!("/d /s /c \"{said} & {what}\""))
            .creation_flags(NEW_CONSOLE_BELOW_NORMAL)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()?;
        Ok(done.success())
    }

    /// What the program says goes into `file`.
    pub fn keep_a_log(file: &Path) -> anyhow::Result<()> {
        use anyhow::Context;
        use std::os::windows::io::IntoRawHandle;
        let log = std::fs::File::create(file).with_context(|| format!("creating {}", file.display()))?.into_raw_handle();
        // SAFETY: the file stays open as long as the program runs.
        unsafe {
            SetStdHandle(STD_OUTPUT_HANDLE, log);
            SetStdHandle(STD_ERROR_HANDLE, log);
        }
        Ok(())
    }
}

/// Elsewhere the title cannot run; the rest of the program builds.
#[cfg(not(windows))]
mod window {
    use std::path::{Path, PathBuf};
    pub fn say(_: &str) {}
    pub fn settings(_: &mut super::Choices, _: bool, _: bool) -> anyhow::Result<bool> {
        Ok(true)
    }
    pub fn settings_asked_for() -> bool {
        false
    }
    pub fn ask(_: &str) -> bool {
        true
    }
    pub fn choose_title(_: &str) -> Option<PathBuf> {
        None
    }
    pub fn free_memory_gb() -> f64 {
        f64::MAX
    }
    pub fn only_one(_: &str) -> bool {
        true
    }
    pub fn has_a_console() -> bool {
        true
    }
    pub fn is_read() -> bool {
        true
    }
    pub fn look(_: &Path, _: &str) -> std::io::Result<bool> {
        Ok(true)
    }
    pub fn stamp() -> String {
        "run".to_owned()
    }
    pub fn keep_a_log(_: &Path) -> anyhow::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_set_up_that_did_not_end_is_asked_about_and_nothing_else_is() {
        let dir = std::env::temp_dir().join(format!("geneva-setup-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let fresh = || Profile {
            cache_dir: Some(dir.clone()),
            frame_generator: Some("xess".into()),
            frame_generation: Some("2x".into()),
            ..Default::default()
        };
        let mut profile = fresh();
        assert!(!after_an_unfinished_setup(&mut profile, |_| panic!("asked, and nothing was left")));
        let left = larp_core::config::unfinished_setup(&dir);
        std::fs::write(&left, "").unwrap();
        assert!(!after_an_unfinished_setup(&mut profile, |q| q == IN_THE_SETUP.question));
        assert_eq!(profile.frame_generator.as_deref(), Some("xess"));
        std::fs::write(&left, format!("{}\r\n", larp_core::config::STOOD_STILL)).unwrap();
        assert_eq!(left_by_the_last_run(&profile), Some(AT_ITS_FIRST_PICTURES));
        assert!(after_an_unfinished_setup(&mut profile, |q| q != AT_ITS_FIRST_PICTURES.question));
        assert!(profile.frame_generator.is_none() && profile.frame_generation.is_none());
        assert!(!after_an_unfinished_setup(&mut profile, |_| panic!("asked, and frame generation is not wanted")));
        std::fs::remove_file(left).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    #[cfg(windows)]
    #[ignore = "opens a console window for a moment"]
    fn a_look_says_how_it_ended() {
        let here = std::env::temp_dir();
        let _ = std::fs::remove_file(here.join("geneva-look.txt"));
        assert!(window::look(&here, "echo seen> geneva-look.txt").unwrap());
        assert_eq!(std::fs::read_to_string(here.join("geneva-look.txt")).unwrap().trim(), "seen");
        assert!(!window::look(&here, "exit 3").unwrap());
        assert!(!window::look(&here, "no-such-program-here.exe > CON 2> geneva-look.txt").unwrap());
    }

    #[test]
    fn a_folder_stands_for_the_title_in_it() {
        let dir = std::env::temp_dir().join(format!("geneva-launch-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("copy").join("game")).unwrap();
        assert_eq!(title_file(&dir.join("copy")), dir.join("copy").join(TITLE));
        std::fs::write(dir.join("copy").join("game").join(TITLE), b"x").unwrap();
        assert_eq!(title_file(&dir.join("copy")), dir.join("copy").join("game").join(TITLE));
        assert_eq!(title_file(Path::new("some.exe")), Path::new("some.exe"));
        // The launcher's folder goes before the one chosen earlier, that one before the places beside the program.
        std::fs::write(dir.join(CHOSEN), "\u{feff}C:\\kept\\title.exe\r\n").unwrap();
        let found = places(Some("C:\\given".into()), None, &dir);
        assert_eq!(found[0], Path::new("C:\\given"));
        assert_eq!(found[1], Path::new("C:\\kept\\title.exe"));
        assert_eq!(found[2], dir.join("game"));
        assert_eq!(found.len(), 4);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    #[cfg(windows)]
    fn a_second_start_is_seen() {
        let name = format!("Local\\geneva-test-{}", std::process::id());
        assert!(window::only_one(&name));
        assert!(!window::only_one(&name));
        assert!(window::only_one(&format!("{name}-other")));
    }

    #[test]
    fn a_launcher_s_folders_go_before_those_of_the_settings() {
        let mut p = Profile { data_dir: Some("a".into()), cache_dir: Some("b".into()), ..Default::default() };
        handed_over(&mut p, |_| Some(OsString::new()));
        assert_eq!((p.data_dir.as_deref(), p.cache_dir.as_deref()), (Some(Path::new("a")), Some(Path::new("b"))));
        handed_over(&mut p, |name| Some(name.to_lowercase().into()));
        assert_eq!(p.data_dir.as_deref(), Some(Path::new("victory_data_dir")));
        assert_eq!(p.cache_dir.as_deref(), Some(Path::new("victory_cache_dir").join("geneva").as_path()));
        handed_over(&mut p, |name| (name == "VICTORY_CACHE_DIR").then(|| "x/geneva".into()));
        assert_eq!(p.cache_dir.as_deref(), Some(Path::new("x/geneva")));
    }
}
