//! Resolve explicit arguments before installing the immutable process profile.
use super::{Cli, Command, Console, launch};
use anyhow::{Context, Result, ensure};
use larp_core::config::Profile;
use std::path::PathBuf;

fn resolve(cli: &mut Cli) -> Result<Profile> {
    let reference = cli
        .reference
        .clone()
        .or_else(|| std::env::var_os("GENEVA_REFERENCE").map(PathBuf::from));
    // Without `--config` whatever asks the card or the cache goes by the settings beside the program, where
    // there are any: started with none at all, a card would be driven without what keeps it from hanging, and
    // what is compiled ahead would lie where no run looks.
    let beside = (!cli.command.as_ref().is_some_and(only_reads) && cli.config.is_none())
        .then(|| larp_core::config::beside_the_program("settings.ini").ok())
        .flatten()
        .filter(|file| file.is_file());
    let picture = larp_hle::settings::picture_choice;
    let mut profile = match (&cli.config, &beside) {
        (Some(file), _) => Profile::read(file, reference.as_deref(), picture)?,
        // A launcher may keep this file at an update: what this version does not know must not stop it.
        (None, Some(file)) => {
            let (profile, unknown) = Profile::read_kept(file, reference.as_deref(), picture)?;
            unknown.into_iter().for_each(launch::note);
            profile
        }
        (None, None) => Profile::default(),
    };
    if cli.command.is_none() {
        cli.command = Some(launch::command(&profile)?);
    }
    match cli.command.as_mut().expect("set above") {
        Command::Translate {
            host_max_wave,
            emit_dump,
            shader_replace,
            this_card,
            ..
        } => {
            if let Some(wave) = *host_max_wave {
                ensure!(matches!(wave, 32 | 64), "--host-max-wave expects 32 or 64");
                profile.host_max_wave = Some(wave);
            }
            // As a run on this card has them. A program translated without the bound on view
            // numbers reads past the end of the view heap where the title asks for a view it has
            // not (a page fault, the card lost).
            if *this_card {
                profile.host_max_wave.get_or_insert(32);
                profile.view_limit.get_or_insert(larp_hle::CAPPED_VIEWS - 1);
            }
            if let Some(path) = emit_dump.take() {
                profile.emit_dump = Some(path)
            }
            if let Some(path) = shader_replace.take() {
                profile.shader_replace = Some(path)
            }
        }
        Command::Run {
            exe,
            console,
            stream_budget,
            card_budget,
            title_args,
            ..
        } => {
            *exe = launch::title_file(exe);
            if cli.config.is_none() {
                launch::console_of_the_settings(console, &profile);
            }
            if console.is_none() {
                *console = profile.console.as_deref().map(|name| {
                    if name == "series-s" {
                        Console::SeriesS
                    } else {
                        Console::SeriesX
                    }
                });
            }
            *stream_budget = stream_budget.or(profile.stream_budget);
            *card_budget = card_budget.or(profile.card_budget);
            if title_args.is_empty() {
                title_args.extend(profile.start_arg.iter().cloned());
            }
        }
        _ => {}
    }
    Ok(profile)
}

/// The commands that only look into files: no settings are needed for them.
fn only_reads(command: &Command) -> bool {
    matches!(command, Command::Inspect { .. } | Command::Census { .. } | Command::LibExports { .. } | Command::ShaderInfo { .. })
}

/// The switches of the environment, which nothing reads any more. A start with them set means a
/// start script from before the settings file: its run would go by other settings than it asks for.
fn old_switches(names: impl Iterator<Item = std::ffi::OsString>) -> Vec<String> {
    let mut found: Vec<_> = names
        .filter_map(|name| name.into_string().ok())
        .filter(|name| name.starts_with("LARP_") && name != larp_core::config::PREVIOUS)
        .collect();
    found.sort();
    found
}

/// Fixes the settings and returns the command, which a start may leave out.
pub(super) fn initialize(cli: &mut Cli) -> Result<Command> {
    let mut profile = resolve(cli)?;
    let command = cli.command.take().expect("resolved");
    let starts = matches!(command, Command::Run { execute: true, .. });
    if starts {
        let old = old_switches(std::env::vars_os().map(|(name, _)| name));
        if cli.config.is_none() {
            launch::prepare(&mut profile, old.len())?;
        } else {
            ensure!(
                old.is_empty(),
                "{} LARP_ variables are set ({}, ...), but settings come from --config alone: nothing was started",
                old.len(),
                old[0]
            );
            ensure!(
                launch::only_run(&profile)? || larp_core::config::previous().is_some(),
                "geneva is running already with the same saves: nothing was started"
            );
            launch::the_player_s(&mut profile, false)?;
        }
        if let Some(parent) = profile
            .compile_journal
            .as_deref()
            .and_then(|p| p.parent())
            .filter(|p| !p.as_os_str().is_empty())
        {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("creating journal directory {}", parent.display()))?;
        }
    }
    // The look over the saved pipelines writes the cache a run would write: a start meanwhile is told to wait.
    if matches!(command, Command::LoadListed { .. }) {
        if cli.config.is_none() {
            launch::prepare_the_look(&mut profile);
        }
        let _ = launch::only_run(&profile);
    }
    if matches!(command, Command::Settings { .. }) && cli.config.is_none() {
        launch::prepare_the_window(&mut profile)?;
    }
    if !starts && !only_reads(&command) {
        launch::the_player_s(&mut profile, false)?;
    }
    larp_core::config::install(profile)?;
    Ok(command)
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[test]
    fn the_settings_of_the_release_are_read_without_launching() {
        let mut cli = Cli::try_parse_from([
            "layer",
            "--config",
            concat!(env!("CARGO_MANIFEST_DIR"), "/../../../config/arc-140t.ini"),
            "--reference",
            "fixtures",
            "run",
            "unused",
        ])
        .unwrap();
        let p = resolve(&mut cli).unwrap();
        let Some(Command::Run {
            console,
            stream_budget,
            card_budget,
            title_args,
            execute,
            ..
        }) = cli.command
        else {
            unreachable!()
        };
        assert!(!execute);
        assert!(matches!(console, Some(Console::SeriesS)));
        assert_eq!((stream_budget, card_budget), (None, Some(10000)));
        assert_eq!(title_args, ["-skipToIIS"]);
        assert_eq!(p.picture.as_deref().unwrap().lines().count(), 3);
        // Every file it names is in the repository, under the same name beside the program in the ready folder.
        let lists = std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../../lists"));
        let named = [
            &p.skip_file, &p.live_skip, &p.skip_pipelines, &p.forms_list, &p.sound_list, &p.pair_shaders,
            &p.arc_native_models, &p.draws_on_demand, &p.rico_mouse_tune, &p.flags_live,
        ];
        for file in named {
            let file = file.as_ref().unwrap();
            assert!(file.parent().unwrap().ends_with("lists"), "{}", file.display());
            assert!(lists.join(file.file_name().unwrap()).is_file(), "{}", file.display());
        }
        assert_eq!((p.frame_generation.as_deref(), p.frame_generator.as_deref()), (Some("2x"), Some("xess")));
        assert_eq!(p.forms_alone, Some(true));
        // What the title's options get of it: without the upscaler the picture is black.
        let fixed = larp_hle::settings::fixed(&p);
        for wanted in [("frame_rate", 30.0), ("upscaler", 3.0), ("upscaler_mode", 0.5), ("frame_generation", 1.0), ("frame_generator", 3.0)] {
            assert!(fixed.contains(&wanted), "{wanted:?} is not among {fixed:?}");
        }
        assert_eq!(p.d3d12_dred, Some(true));
        assert_eq!(p.drop_entity_types.as_deref(), Some(""));
        assert_eq!(p.upscaler_scale, Some(0.5));
        assert_eq!(p.indirect_check, Some(false));
        assert_eq!(p.clamp_batch.as_deref(), Some("all"));
        assert!(p.list_cut.is_some(), "without it the card hung within seconds");
    }

    #[test]
    fn switches_of_the_environment_are_noticed() {
        let names = ["PATH", "LARP_STEADY", larp_core::config::PREVIOUS, "LARP_FOG"].map(Into::into);
        assert_eq!(old_switches(names.into_iter()), ["LARP_FOG", "LARP_STEADY"]);
        assert!(old_switches(["LARPING".into()].into_iter()).is_empty());
    }

    #[test]
    fn offline_arguments_do_not_require_a_profile() {
        let mut cli = Cli::try_parse_from([
            "layer",
            "translate",
            "--host-max-wave",
            "32",
            "--emit-dump",
            "sample dir",
            "--shader-replace",
            "files",
            "archive",
        ])
        .unwrap();
        let p = resolve(&mut cli).unwrap();
        assert_eq!(p.host_max_wave, Some(32));
        assert_eq!(p.emit_dump, Some(PathBuf::from("sample dir")));
        assert_eq!(p.shader_replace, Some(PathBuf::from("files")));
        let mut bad =
            Cli::try_parse_from(["layer", "translate", "--host-max-wave", "40", "archive"])
                .unwrap();
        assert!(resolve(&mut bad).is_err());
    }
}
