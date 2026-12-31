//! `larp`: the command-line front end.
//!
//! Every command reads the user's own files and writes only to stdout or to
//! the user's cache directory (outside the repository).

mod agility;
mod bodies;
/// The build script's check of the ray queries, here for its tests.
#[cfg(test)]
#[path = "../build_hits.rs"]
mod build_hits;
mod profile;
mod census;
mod controls;
mod copyback;
mod heap_events;
mod hooks;
mod inspect;
mod launch;
mod mips;
#[cfg(windows)]
mod panel;
mod pieces;
mod run;
mod shader;
mod subrender;
mod translate;

use std::path::PathBuf;

use anyhow::Result;
use clap::{Parser, Subcommand, ValueEnum};

#[derive(Parser)]
#[command(
    name = "geneva",
    version,
    about = "Run an Xbox Series title natively on Windows"
)]
struct Cli {
    /// Load one immutable text profile before starting workers.
    #[arg(long, global = true)]
    config: Option<PathBuf>,
    /// Root of the external preset assets.
    #[arg(long, global = true)]
    reference: Option<PathBuf>,
    /// Without one: `run <the title> --execute`.
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Summarise one PE image: headers, sections, imports, TLS, build id.
    Inspect {
        file: PathBuf,
        /// List every imported function.
        #[arg(long)]
        imports: bool,
        /// List every exported function.
        #[arg(long)]
        exports: bool,
    },
    /// Aggregate the imports of every PE image under the given paths and
    /// show which ones our runtime covers. Defaults to the game directory
    /// (`game_dir`).
    Census {
        paths: Vec<PathBuf>,
        /// Do not count host pass-through as covered.
        #[arg(long)]
        strict: bool,
        /// List every missing `dll!function`, most used first.
        #[arg(long)]
        missing: bool,
    },
    /// List the `dll!export` pairs an import library describes.
    LibExports {
        lib: PathBuf,
        /// List every export, not just per-DLL counts.
        #[arg(long)]
        list: bool,
    },
    /// Find shader containers in files or directories (also inside engine
    /// archives, if uncompressed) and report their layout.
    ShaderInfo {
        paths: Vec<PathBuf>,
        /// Print one line per container found.
        #[arg(long)]
        verbose: bool,
        /// Also list the decoded native instructions (implies --verbose).
        #[arg(long)]
        disasm: bool,
    },
    /// Run every shader found (containers, SGD5 files) through the
    /// translator and report what it cannot handle yet.
    Translate {
        paths: Vec<PathBuf>,
        /// Check emitted DXIL with dxil.dll's validator (`dxil`,
        /// else the newest Windows SDK's).
        #[arg(long)]
        validate: bool,
        /// Also create a host D3D12 pipeline for each emitted shader.
        #[arg(long)]
        pipelines: bool,
        /// Translate for this computer's graphics card, as a run does (what
        /// it lacks, and that it keeps every view's end).
        #[arg(long)]
        this_card: bool,
        /// Print one line per program and outcome.
        #[arg(long)]
        list: bool,
        /// Worker threads (default: every logical core).
        #[arg(long)]
        jobs: Option<usize>,
        #[arg(long, value_parser = clap::value_parser!(u32).range(1..))]
        host_max_wave: Option<u32>,
        #[arg(long)]
        emit_dump: Option<PathBuf>,
        #[arg(long)]
        shader_replace: Option<PathBuf>,
        /// The compute programs in host waves of 16 lanes (or of 8, `--small-waves=8`), and only those that
        /// can be and bind the same: the second versions of `arc_twins`.
        #[arg(long, num_args = 0..=1, require_equals = true, default_missing_value = "16", value_parser = ["8", "16"])]
        small_waves: Option<String>,
        /// The numbers a program is given taken for sound ones (`emit::with_sound_numbers`): the programs of
        /// `sound_list`, and with --small-waves second versions of that kind.
        #[arg(long)]
        sound_numbers: bool,
        /// The mesh programs as their `vertices` or their `triangles` alone (`emit::MeshPart`), and only those.
        #[arg(long)]
        mesh_part: Option<String>,
    },
    /// Build one of the title's listed compute programs by itself, into the cache the runs read (after
    /// a change of graphics driver). The settings must be those of the runs.
    Build {
        /// The program's hash, 16 hex digits.
        program: String,
    },
    /// Build the draw pipelines a file names into the same cache, several at a time: lines of an entry's
    /// name and its programs, as the compile journals of earlier runs have them.
    BuildDraws {
        names: PathBuf,
        #[arg(long, default_value_t = 12)]
        workers: usize,
        /// Note those that are there as drawn with: the title's next starts make them and keep them.
        #[arg(long)]
        drawn: bool,
    },
    /// Put every translation a run can ask for into the shader cache, so that none is made while the
    /// title runs. The settings must be those of the runs.
    TranslateAhead {
        #[arg(long, default_value_t = 12)]
        workers: usize,
    },
    /// Load the title's listed pipelines as a run's start does, with no title running, and say what it
    /// takes of memory. The settings must be those of the runs.
    LoadListed {
        /// How many of those left for their first use are then asked for, of each kind.
        #[arg(long, default_value_t = 200)]
        ask: usize,
        /// Then make every listed draw pipeline once with this many threads, so that those saved under
        /// another graphics driver are compiled now and not at their first draw.
        #[arg(long, default_value_t = 0)]
        refresh: usize,
        /// And for the mesh pipelines this file names (`[mesh <hash>, pixel <hash>]` in a line, as the
        /// compile journals of runs have them) also what stands for them without the mesh stage
        /// (`arc_plain_mesh`).
        #[arg(long)]
        plain: Option<PathBuf>,
    },
    /// Prepare, map and bind a title executable; with --execute, run it.
    Run {
        /// The title's program, or the folder it lies in.
        exe: PathBuf,
        /// What unimplemented imports do when called.
        #[arg(long, value_enum, default_value_t = Unimplemented::Trap)]
        unimplemented: Unimplemented,
        /// Disable host pass-through (everything must be implemented by us).
        #[arg(long)]
        strict: bool,
        /// Actually start the title. Without it, stop after binding.
        #[arg(long)]
        execute: bool,
        /// The console model the title sees (device type, memory).
        #[arg(long, value_enum)]
        console: Option<Console>,
        /// The title's budget for streamed memory (texture levels and
        /// geometry) in MB, in place of the one it sets for the console it
        /// sees: for a card with less memory than that console. Lower
        /// only; the title drops levels to fit.
        #[arg(long, value_name = "MB")]
        stream_budget: Option<u64>,
        /// The budget of the card's memory the layer goes by, in MB, in
        /// place of the system's where it is lower: for a card other
        /// programs share, or to run as a smaller card.
        #[arg(long, value_name = "MB")]
        card_budget: Option<u64>,
        /// Arguments for the title, after `--` (it reads the whole command
        /// line; a title that relaunches itself passes some).
        #[arg(last = true)]
        title_args: Vec<String>,
    },
    /// Show the configured paths (`game_dir`,
    /// `cache_dir`, `data_dir`) and check them.
    Config,
    /// Open the window with the settings a player may change. What is chosen counts from the next start.
    Settings {
        /// As it comes before a start: with Play, and not at all once it was switched off. Ends with 3 where it was closed.
        #[arg(long)]
        before_a_start: bool,
    },
}

#[derive(Clone, Copy, ValueEnum)]
enum Unimplemented {
    Trap,
    Zero,
}

#[derive(Clone, Copy, ValueEnum)]
enum Console {
    SeriesX,
    SeriesS,
}

fn main() -> Result<()> {
    let cli = Cli::try_parse().unwrap_or_else(|why| {
        launch::not_understood(&why);
        why.exit()
    });
    let alone = launch::alone(&cli) || (cli.config.is_none() && matches!(cli.command, Some(Command::Settings { .. })));
    let done = begin(cli);
    // The player closed the settings window: that is no failure for a launcher to report.
    if done.as_ref().is_err_and(|e| e.is::<launch::Closed>()) {
        return Ok(());
    }
    // Nobody else says it: a launcher may show no console.
    if alone && let Err(e) = &done && !e.is::<launch::Told>() {
        launch::say(&format!("{e:#}"));
    }
    done
}

fn begin(mut cli: Cli) -> Result<()> {
    let alone = launch::alone(&cli);
    let command = profile::initialize(&mut cli)?;
    larp_core::logging::init();
    launch::say_notes();
    larp_tracy::thread_name("larp-main");
    larp_tracy::wait_for_profiler();
    match command {
        Command::Inspect {
            file,
            imports,
            exports,
        } => inspect::run(&file, imports, exports),
        Command::Census {
            paths,
            strict,
            missing,
        } => census::run(paths, strict, missing),
        Command::LibExports { lib, list } => inspect::lib_exports(&lib, list),
        Command::ShaderInfo {
            paths,
            verbose,
            disasm,
        } => shader::run(paths, verbose || disasm, disasm),
        Command::Translate {
            paths,
            validate,
            pipelines,
            this_card,
            list,
            jobs,
            small_waves,
            mesh_part,
            sound_numbers,
            ..
        } => {
            // `view_limit=<null slot>`: translate as on a host whose view heap is capped
            // there, with the end of the title's slots that follows from it.
            if let Some(n) = larp_core::config::active().view_limit {
                larp_hle::translate_as_host(n);
            }
            if this_card && !pipelines {
                translate::ask_card()?;
            }
            let small_waves = small_waves.and_then(|n| n.parse().ok()).unwrap_or(0);
            translate::run(paths, validate, pipelines, list, jobs, small_waves, mesh_part, sound_numbers)
        }
        Command::Build { program } => build(&program),
        Command::BuildDraws { names, workers, drawn } => {
            use larp_hle::modules::d3d12x;
            open_caches()?;
            let text = std::fs::read_to_string(&names)?;
            let done = d3d12x::build_draws(&text, workers, drawn, |s| larp_core::outln!("{s}")).map_err(anyhow::Error::msg)?;
            larp_core::outln!("{done}");
            Ok(())
        }
        Command::TranslateAhead { workers } => {
            open_caches()?;
            let done = larp_hle::modules::d3d12x::translate_ahead(workers, |s| larp_core::outln!("{s}")).map_err(anyhow::Error::msg)?;
            larp_core::outln!("{done}");
            Ok(())
        }
        Command::LoadListed { ask, refresh, plain } => {
            open_caches()?;
            let plain = plain.map(std::fs::read_to_string).transpose()?;
            larp_hle::modules::d3d12x::load_listed(ask, refresh, plain.as_deref(), |s| larp_core::outln!("{s}")).map_err(anyhow::Error::msg)
        }
        Command::Run {
            exe,
            unimplemented,
            strict,
            execute,
            console,
            stream_budget,
            card_budget,
            title_args,
        } => {
            run::run(&exe, unimplemented, strict, execute, console.unwrap_or(Console::SeriesX), stream_budget, card_budget, &title_args, alone)
        }
        Command::Config => show_config(),
        Command::Settings { before_a_start } => launch::settings(before_a_start),
    }
}

/// The saved translations and pipelines, and our replacements, as a run opens them.
fn open_caches() -> Result<()> {
    use larp_hle::modules::d3d12x;
    let cfg = larp_core::Config::load()?;
    d3d12x::use_shader_cache(cfg.cache_subdir("shaders")?);
    d3d12x::shader_replace::open().map_err(anyhow::Error::msg)
}

fn build(program: &str) -> Result<()> {
    use larp_hle::modules::d3d12x;
    open_caches()?;
    let (seconds, written) = d3d12x::build_listed(program).map_err(anyhow::Error::msg)?;
    larp_core::outln!(
        "{program}: {} in {seconds:.1} s",
        if written > 0 { "built and saved" } else { "taken from its saved build" }
    );
    Ok(())
}

fn show_config() -> Result<()> {
    let cfg = larp_core::Config::load()?;
    let game = match &cfg.game_dir {
        Some(p) if p.exists() => format!("{}", p.display()),
        Some(p) => format!("{}  (does not exist)", p.display()),
        None => "(not set)".to_owned(),
    };
    larp_core::outln!("game_dir    : {game}");
    larp_core::outln!("cache_dir   : {}", cfg.cache_dir.display());
    larp_core::outln!("data_dir    : {}", cfg.data_dir.display());
    for p in cfg.game_dir.iter().chain([&cfg.cache_dir, &cfg.data_dir]) {
        if let Err(e) = larp_core::ensure_outside_repo(p) {
            larp_core::outln!("POLICY VIOLATION: {e}");
        }
    }
    Ok(())
}

/// Paths given on the command line, or the game directory (`game_dir`).
pub(crate) fn default_paths(paths: Vec<PathBuf>) -> Result<Vec<PathBuf>> {
    if !paths.is_empty() {
        return Ok(paths);
    }
    let game = larp_core::Config::load()?.game_dir;
    anyhow::ensure!(game.is_some(), "no paths given and game_dir is not set");
    Ok(game.into_iter().collect())
}
