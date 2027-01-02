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

/// Asked once where Windows' developer mode is off, and again after a run in which the graphics card stood still.
const DEVELOPER_MODE: &str = "Windows' developer mode is off on this computer.\n\nWith it on, the graphics driver builds every shader in full \
     before the game uses it. With it off, it hands out quick versions first and goes on building while you play. geneva has only been played \
     with it on.\n\nSwitch it on now?\n\nYes: Windows' page for it opens. You can switch it off again any time; while it is on, apps from \
     outside the Store are easier to install.\nNo: start without it.";

/// Before a start: whether the graphics driver will build every program in full before it is used ([`DEVELOPER_MODE`]). What was saved
/// while it did not is made once more.
fn whole_builds(profile: &Profile) -> Result<()> {
    whole_builds_with(profile, window::developer_mode, window::ask, window::switch_it_on, window::say)
}

fn whole_builds_with(
    profile: &Profile,
    is_on: impl Fn() -> bool,
    ask: impl Fn(&str) -> bool,
    switch_it_on: impl Fn(),
    say: impl Fn(&str),
) -> Result<()> {
    let wanted = profile.background_work.as_deref().is_some_and(|v| matches!(v.trim(), "off" | "0"));
    let Some(cache) = profile.cache_dir.as_ref().filter(|_| wanted) else { return Ok(()) };
    let (quick, saved) = (larp_core::config::quick_builds(cache), cache.join("pipelines"));
    if !is_on() {
        let told = quick.exists();
        let stood = said_by_the_last_run(profile) == Some(AT_THE_CARD);
        // (Written before the question: what an earlier version saved was made without it as well.)
        std::fs::create_dir_all(cache)
            .and_then(|()| std::fs::write(&quick, "The pipelines in this folder were made with Windows' developer mode off.\r\n"))
            .with_context(|| format!("writing {}", quick.display()))?;
        if !told || stood {
            if ask(DEVELOPER_MODE) {
                switch_it_on();
            }
        }
        if !is_on() {
            note("Windows' developer mode is off: the graphics driver builds every program quickly first, and in full while you play".to_owned());
            return Ok(());
        }
    }
    if !quick.exists() {
        return Ok(());
    }
    let any = saved.join("created-pipelines.bin").is_file();
    if saved.is_dir() {
        std::fs::remove_dir_all(&saved).with_context(|| format!("removing {}", saved.display()))?;
    }
    std::fs::remove_file(&quick).with_context(|| format!("removing {}", quick.display()))?;
    // (A stand of the card before this says nothing of the next run.)
    heard(profile, said_by_the_last_run(profile));
    if any {
        note("Windows' developer mode is on now: the pipelines are made once more, in full".to_owned());
        say("Windows' developer mode is on now, so geneva makes the shaders once more. This start takes as long as the first one, about 10 minutes.");
    }
    Ok(())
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
        let left = left_by_the_last_run(profile, &mut choices);
        let gone = window::settings(&mut choices, true, left.map(|l| (l.key, l.row)));
        if gone.is_ok() {
            heard(profile, left);
        }
        match gone {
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
    if before_a_start {
        whole_builds(larp_core::config::active())?;
    }
    let Some((mut choices, Some(file))) = player::ours().clone() else { anyhow::bail!("there are no settings to change") };
    if before_a_start && !choices.ask && !window::settings_asked_for() {
        return Ok(());
    }
    let was = choices.clone();
    let left = left_by_the_last_run(larp_core::config::active(), &mut choices);
    let go = window::settings(&mut choices, before_a_start, left.map(|l| (l.key, l.row)))?;
    heard(larp_core::config::active(), left);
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
    if first {
        whole_builds(profile)?;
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
        if !shown && let Some((key, name)) = after_the_last_run(profile, window::ask)? {
            if let Err(e) = player::change(|c| c.pick_named(key, name)) {
                note(format!("that is not kept for the next start: {e}"));
            }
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

/// What the player is told and asked after a run that went wrong at Intel's frame generation, or in which the card stood still.
#[derive(Clone, Copy, PartialEq, Debug)]
struct Left {
    /// The row of the settings it is about.
    key: &'static str,
    /// In the settings' window, at that row.
    row: &'static str,
    /// Where that window does not come.
    question: &'static str,
}

/// The row of the pictures between the drawn ones.
const BETWEEN: &str = "frame_generation";

/// It ended while that was being set up: it was closed, or stopped there.
const IN_THE_SETUP: Left = Left {
    key: BETWEEN,
    row: "The last start ended while this was still being set up. Leave it on to try again, or choose Off.",
    question: "The last start ended while Intel's frame generation was still being set up.\n\nThat happens once on a PC and takes from half a \
         minute to a few minutes. The window shows how long it has been at it.\n\nTry again?\n\nYes: set it up. After 3 minutes the game starts \
         without it.\nNo: leave frame generation out. To have it back, hold Shift while geneva starts: that opens its settings.",
};
/// It stood still for good when that made its first pictures (`larp_gpu::xefg`).
const AT_ITS_FIRST_PICTURES: Left = Left {
    key: BETWEEN,
    row: "The last start stood still when this made its first pictures. Choose Off to go without it, or leave it on to try again.",
    question: "The last start stood still when Intel's frame generation made its first pictures.\n\nTry it again?\n\nYes: start with it.\nNo: \
         leave frame generation out. To have it back, hold Shift while geneva starts: that opens its settings.",
};

/// The card ended nothing more of what it was given (`larp_gpu::stall`).
const AT_THE_CARD: Left = Left {
    key: player::SAFE_MODE,
    row: "The last start stood still: the graphics chip did not finish its work. So this is on now.",
    question: "The last start stood still: the graphics chip did not finish its work.\n\nStart in safe mode?\n\nYes: the chip gets all its \
         work in a single row, for the next starts too. Slower.\nNo: as before. To change it later, hold Shift while geneva starts: that \
         opens its settings.",
};
/// The same in safe mode.
const AT_THE_CARD_IN_SAFE_MODE: Left = Left {
    row: "The last start stood still although this was on. Its log says where the chip stood: please send it in.",
    ..AT_THE_CARD
};

/// What a window may say at its rows, for the test of its room.
#[cfg(test)]
pub fn troubles() -> impl Iterator<Item = (&'static str, &'static str)> {
    [IN_THE_SETUP, AT_ITS_FIRST_PICTURES, AT_THE_CARD, AT_THE_CARD_IN_SAFE_MODE].into_iter().map(|l| (l.key, l.row))
}

/// What the run before this one wrote down of that, if anything.
fn said_by_the_last_run(profile: &Profile) -> Option<Left> {
    let said = std::fs::read(larp_core::config::unfinished_setup(profile.cache_dir.as_deref()?)).ok()?;
    let is = |what: &str| said.starts_with(what.as_bytes());
    Some(match () {
        () if is(larp_core::config::CARD_STOOD) => AT_THE_CARD,
        () if is(larp_core::config::STOOD_STILL) => AT_ITS_FIRST_PICTURES,
        () => IN_THE_SETUP,
    })
}

/// The same for the settings' window; safe mode is switched on in `choices` where the card stood still.
fn left_by_the_last_run(profile: &Profile, choices: &mut Choices) -> Option<Left> {
    let left = said_by_the_last_run(profile)?;
    if left != AT_THE_CARD {
        return Some(left);
    }
    if choices.is_at(player::SAFE_MODE, "On") {
        return Some(AT_THE_CARD_IN_SAFE_MODE);
    }
    choices.pick_named(player::SAFE_MODE, "On");
    Some(left)
}

/// A stand of the card was told of: it is written down anew when there is another.
fn heard(profile: &Profile, left: Option<Left>) {
    if left.is_some_and(|l| l.key == player::SAFE_MODE)
        && let Some(cache) = &profile.cache_dir
    {
        let _ = std::fs::remove_file(larp_core::config::unfinished_setup(cache));
    }
}

/// After such a run the player says how to go on, where no window with the settings comes. The row and its choice that count from now on.
fn after_the_last_run(profile: &mut Profile, ask: impl Fn(&str) -> bool) -> Result<Option<(&'static str, &'static str)>> {
    let Some(left) = said_by_the_last_run(profile) else { return Ok(None) };
    if left == AT_THE_CARD {
        heard(profile, Some(left));
        let mut choices = Choices::of(profile);
        if choices.is_at(player::SAFE_MODE, "On") || !ask(left.question) {
            return Ok(None);
        }
        note("in safe mode: the graphics card stood still last time".to_owned());
        choices.pick_named(player::SAFE_MODE, "On");
        choices.apply(profile)?;
        return Ok(Some((player::SAFE_MODE, "On")));
    }
    let wants = profile.frame_generator.as_deref().is_some_and(|g| matches!(g, "xess" | "3"));
    if !wants || ask(left.question) {
        return Ok(None);
    }
    note("without Intel's frame generation: it went wrong last time, and it was not wanted again".to_owned());
    profile.frame_generator = None;
    profile.frame_generation = None;
    Ok(Some((BETWEEN, "Off")))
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

    pub fn settings(choices: &mut super::Choices, before_a_start: bool, left: Option<crate::panel::Trouble>) -> anyhow::Result<bool> {
        use crate::panel::{For, show};
        show(choices, if before_a_start { For::AStart } else { For::Itself }, left)
    }

    pub use crate::panel::asked_for as settings_asked_for;

    pub fn ask(text: &str) -> bool {
        message(text, MB_YESNO) == IDYES
    }

    /// Whether Windows' developer mode is on, by the switch in its settings or by who looks after the computer.
    pub fn developer_mode() -> bool {
        use windows_sys::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RegGetValueW};
        [r"SOFTWARE\Microsoft\Windows\CurrentVersion\AppModelUnlock", r"SOFTWARE\Policies\Microsoft\Windows\Appx"].iter().any(|key| {
            let (key, name) = (wide(key), wide("AllowDevelopmentWithoutDevLicense"));
            let (mut value, mut bytes) = (0u32, size_of::<u32>() as u32);
            // SAFETY: two texts that end in 0, and a number with its size.
            let status = unsafe {
                RegGetValueW(
                    HKEY_LOCAL_MACHINE,
                    key.as_ptr(),
                    name.as_ptr(),
                    RRF_RT_REG_DWORD,
                    std::ptr::null_mut(),
                    (&raw mut value).cast(),
                    &mut bytes,
                )
            };
            status == 0 && value != 0
        })
    }

    /// Opens Windows' page with that switch, and waits until the player is back.
    pub fn switch_it_on() {
        use windows_sys::Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL};
        let (open, page) = (wide("open"), wide("ms-settings:developers"));
        let none = std::ptr::null();
        // SAFETY: two texts that end in 0; no window it belongs to.
        unsafe { ShellExecuteW(std::ptr::null_mut(), open.as_ptr(), page.as_ptr(), none, none, SW_SHOWNORMAL) };
        say("Switch Developer Mode on in the window that has opened and say yes to Windows' question.\n\nThen press OK here.");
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
    pub fn developer_mode() -> bool {
        true
    }
    pub fn switch_it_on() {}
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
    fn what_was_saved_without_developer_mode_is_made_once_more_with_it() {
        use std::cell::Cell;
        let dir = std::env::temp_dir().join(format!("geneva-builds-{}", std::process::id()));
        let (saved, quick) = (dir.join("pipelines").join("created-pipelines.bin"), larp_core::config::quick_builds(&dir));
        let save = || {
            std::fs::create_dir_all(saved.parent().unwrap()).unwrap();
            std::fs::write(&saved, "").unwrap();
        };
        let profile = Profile { cache_dir: Some(dir.clone()), background_work: Some("off".into()), ..Default::default() };
        let (on, asked, said) = (Cell::new(true), Cell::new(0), Cell::new(0));
        let start = |yes: bool| {
            (asked.set(0), said.set(0));
            let ask = |_: &str| {
                asked.set(asked.get() + 1);
                yes
            };
            whole_builds_with(&profile, || on.get(), ask, || on.set(true), |_| said.set(said.get() + 1)).unwrap();
            (asked.get(), said.get(), saved.exists(), quick.exists())
        };
        // On: nothing is asked and nothing touched.
        save();
        assert_eq!(start(false), (0, 0, true, false));
        // Off: asked once, and kept in mind.
        on.set(false);
        assert_eq!(start(false), (1, 0, true, true));
        assert_eq!(start(false), (0, 0, true, true));
        // Switched on by the player since.
        on.set(true);
        assert_eq!(start(false), (0, 1, false, false));
        assert_eq!(start(false), (0, 0, false, false));
        // Switched on at the question: what an earlier version saved goes as well; where nothing is saved, nothing is said.
        on.set(false);
        save();
        assert_eq!(start(true), (1, 1, false, false));
        on.set(false);
        assert_eq!(start(true), (1, 0, false, false));
        // After a stand of the card it is asked again, and the stand does not count for the run after it was switched on.
        on.set(false);
        assert_eq!(start(false).0, 1);
        let left = larp_core::config::unfinished_setup(&dir);
        std::fs::write(&left, larp_core::config::CARD_STOOD).unwrap();
        assert_eq!((start(false).0, left.exists()), (1, true));
        assert_eq!((start(true).0, left.exists()), (1, false));
        // Without the setting the driver builds as it likes.
        on.set(false);
        let free = Profile { cache_dir: Some(dir.clone()), ..Default::default() };
        whole_builds_with(&free, || on.get(), |_| panic!("asked"), || {}, |_| {}).unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }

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
        assert_eq!(after_the_last_run(&mut profile, |_| panic!("asked, and nothing was left")).unwrap(), None);
        let left = larp_core::config::unfinished_setup(&dir);
        std::fs::write(&left, "").unwrap();
        assert_eq!(after_the_last_run(&mut profile, |q| q == IN_THE_SETUP.question).unwrap(), None);
        assert_eq!(profile.frame_generator.as_deref(), Some("xess"));
        std::fs::write(&left, format!("{}\r\n", larp_core::config::STOOD_STILL)).unwrap();
        assert_eq!(said_by_the_last_run(&profile), Some(AT_ITS_FIRST_PICTURES));
        assert_eq!(after_the_last_run(&mut profile, |q| q != AT_ITS_FIRST_PICTURES.question).unwrap(), Some((BETWEEN, "Off")));
        assert!(profile.frame_generator.is_none() && profile.frame_generation.is_none());
        assert_eq!(after_the_last_run(&mut profile, |_| panic!("asked, and frame generation is not wanted")).unwrap(), None);
        // The card stood still: safe mode, by itself in the window and with a yes without one; told apart where it was on already.
        let stood = || std::fs::write(&left, format!("{}\r\n", larp_core::config::CARD_STOOD)).unwrap();
        stood();
        let (mut profile, mut choices) = (fresh(), Choices::of(&fresh()));
        assert_eq!(left_by_the_last_run(&profile, &mut choices), Some(AT_THE_CARD));
        assert_eq!(choices.says(), ["safe_mode = On"]);
        assert_eq!(left_by_the_last_run(&profile, &mut choices), Some(AT_THE_CARD_IN_SAFE_MODE));
        assert_eq!(after_the_last_run(&mut profile, |_| false).unwrap(), None);
        assert!(!left.exists() && said_by_the_last_run(&profile).is_none());
        stood();
        assert_eq!(after_the_last_run(&mut profile, |q| q == AT_THE_CARD.question).unwrap(), Some((player::SAFE_MODE, "On")));
        assert_eq!((profile.one_queue, profile.copy_queue, profile.rt_whole), (Some(true), Some(false), Some(true)));
        stood();
        assert_eq!(after_the_last_run(&mut profile, |_| panic!("asked, and it is on")).unwrap(), None);
        stood();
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
