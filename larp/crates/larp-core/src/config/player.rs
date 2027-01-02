//! What a player changes: rows of choices, each of which stands for one line of `settings.ini` or a few that belong together.
//!
//! The window before a start (`apps/larp` `panel.rs`) shows the rows. What was changed is kept in a file of its own beside the
//! saves ([`FILE`]) and goes before `settings.ini`, which comes anew with every version. It holds the names of the choices and not what they stand for, and only those that
//! `settings.ini` does not say itself: a later version may do better with the same name.

use super::profile::Profile;
use anyhow::{Context, Result};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

/// The file's name, in the folder of the saves.
pub const FILE: &str = "geneva-settings.ini";

pub struct Choice {
    /// As it is shown, and as the file has it.
    pub name: &'static str,
    /// The lines of `settings.ini` it stands for. An empty value: without that line.
    pub lines: &'static [(&'static str, &'static str)],
    /// What is known of it.
    pub note: &'static str,
}

pub struct Row {
    /// As the file has it.
    pub key: &'static str,
    pub label: &'static str,
    pub about: &'static str,
    pub choices: &'static [Choice],
}

pub struct Group {
    pub name: &'static str,
    pub rows: &'static [Row],
}

const fn c(name: &'static str, lines: &'static [(&'static str, &'static str)], note: &'static str) -> Choice {
    Choice { name, lines, note }
}

pub static GROUPS: [Group; 4] = [
    Group {
        name: "Picture",
        rows: &[
            Row {
                key: "window",
                label: "Screen",
                about: "Alt+Enter switches between a window and the whole screen while you play.",
                choices: &[
                    c("Window", &[("borderless", ""), ("present_lines", "")], ""),
                    c(
                        "Fullscreen",
                        &[("borderless", "1"), ("present_lines", "")],
                        "Nothing behind it is drawn. Black bars where your screen has another shape than the game.",
                    ),
                    c(
                        "Fullscreen, faster",
                        &[("borderless", "1"), ("present_lines", "1080")],
                        "On an Arc 140T 3.6 ms a picture quicker and 0.3 GB less memory. Letters get a little softer.",
                    ),
                ],
            },
            Row {
                key: "resolution",
                label: "Resolution",
                about: "The size the game is drawn at. XeSS enlarges that to your window. Nothing else changes the speed as much. \
                        F7 goes to a smaller one while you play.",
                choices: &[
                    c(
                        "720 x 400",
                        &[("upscaler_scale", "0.375"), ("indirect_one_d", "32768")],
                        "On an Arc 140T 9.4 ms a picture quicker than 960 x 544. Thin wires break up.",
                    ),
                    c(
                        "832 x 464",
                        &[("upscaler_scale", "0.4333"), ("indirect_one_d", "32768")],
                        "On an Arc 140T 5.6 ms a picture quicker than 960 x 544.",
                    ),
                    c("960 x 544", &[("upscaler_scale", "0.5"), ("indirect_one_d", "32768")], "What geneva was tuned with."),
                    c(
                        "1280 x 720",
                        &[("upscaler_scale", "0.6667"), ("indirect_one_d", "58000")],
                        "1.8 times the pixels of 960 x 544: sharper, and much slower.",
                    ),
                    c(
                        "1920 x 1080",
                        &[("upscaler_scale", "1"), ("indirect_one_d", "65535")],
                        "4 times the pixels of 960 x 544. XeSS then only smooths the edges. For strong cards.",
                    ),
                ],
            },
            Row {
                key: "anti_aliasing",
                label: "Anti-aliasing",
                about: "XeSS smooths edges by itself, over several pictures. On top of that the finished picture can be smoothed once \
                        more: wires, railings, roofs.",
                choices: &[
                    c("XeSS only", &[("last_smooth", "0")], ""),
                    c("XeSS + low", &[("last_smooth", "0.4")], ""),
                    c("XeSS + medium", &[("last_smooth", "0.75")], ""),
                    c("XeSS + high", &[("last_smooth", "1")], "Fine detail gets a little softer."),
                ],
            },
            Row {
                key: "sharpness",
                label: "Sharpness",
                about: "Makes fine detail clearer after the picture was enlarged. Smoothed edges are left alone.",
                choices: &[
                    c("Off", &[("last_sharp", "0")], ""),
                    c("Low", &[("last_sharp", "0.4")], ""),
                    c("Medium", &[("last_sharp", "0.65")], ""),
                    c("High", &[("last_sharp", "0.9")], ""),
                ],
            },
            Row {
                key: "texture_sharpness",
                label: "Texture sharpness",
                about: "How much finer the textures of roads, walls, clothes and faces are taken than the small picture would need. XeSS turns \
                        that into detail.",
                choices: &[
                    c("Off", &[("finer_textures", "")], "As in every version before 1.0.3: soft surfaces."),
                    c("Low", &[("finer_textures", "0")], "What Intel advises for XeSS."),
                    c("Medium", &[("finer_textures", "0.5")], ""),
                    c("High", &[("finer_textures", "1")], "What the game asks for on its console. Fine patterns may shimmer."),
                ],
            },
            Row {
                key: "texture_filtering",
                label: "Texture filtering",
                about: "Roads, floors and walls seen at a low angle: over how many points a texture is smoothed there. More is sharper.",
                choices: &[
                    c("Game's own", &[("surface_filter", "")], "2x to 8x. As in every version before 1.0.3."),
                    c("8x", &[("surface_filter", "8")], ""),
                    c("16x", &[("surface_filter", "16")], ""),
                ],
            },
            Row {
                key: "motion_blur",
                label: "Motion blur",
                about: "The game's own blur when you or the view move fast.",
                choices: &[c("Off", &[("picture.motion_blur", "off")], ""), c("On", &[("picture.motion_blur", "on")], "")],
            },
            Row {
                key: "dark_edges",
                label: "Dark picture edges",
                about: "The game darkens the rim of its picture in two ways: a round shade, and darker sides. F5 changes it while you play.",
                choices: &[
                    c("None", &[("vignette", "0"), ("dark_edges", "0")], ""),
                    c("Sides only", &[("vignette", "0"), ("dark_edges", "1")], ""),
                    c("As in the game", &[("vignette", "1"), ("dark_edges", "1")], ""),
                ],
            },
        ],
    },
    Group {
        name: "Frame rate",
        rows: &[
            Row {
                key: "frame_generation",
                label: "Frame generation",
                about: "Intel's XeSS makes up pictures between the drawn ones. Movement looks smoother; the game does not answer faster. \
                        F4 changes it while you play.",
                choices: &[
                    c(
                        "Off",
                        &[("frame_generator", ""), ("frame_generation", "")],
                        "Intel's part is left out altogether, F4 does nothing, and 0.6 GB of memory stay free.",
                    ),
                    c(
                        "2x",
                        &[("frame_generator", "xess"), ("frame_generation", "2x")],
                        "One made-up picture to each drawn one. On an Arc 140T 17.6 drawn and 35 shown a second, against 21.5 without. \
                         The first start on a computer sets it up once, which takes 20 seconds to 3 minutes.",
                    ),
                    c(
                        "3x",
                        &[("frame_generator", "xess"), ("frame_generation", "3x")],
                        "Two made-up pictures to each drawn one. Not measured yet.",
                    ),
                    c(
                        "4x",
                        &[("frame_generator", "xess"), ("frame_generation", "4x")],
                        "Three made-up pictures to each drawn one. Not measured yet.",
                    ),
                ],
            },
            Row {
                key: "frame_limit",
                label: "Frame rate limit",
                about: "The most pictures the game draws in a second; made-up ones come on top. Below the limit they come as fast as your \
                        card makes them.",
                choices: &[
                    c("20", &[("frame_rate", "30"), ("fps_cap", "20")], "Steadier where the card does not reach 30."),
                    c("30", &[("frame_rate", "30"), ("fps_cap", "30")], ""),
                    c("40", &[("frame_rate", "40"), ("fps_cap", "40")], "For stronger cards. Not tried yet."),
                    c("60", &[("frame_rate", "60"), ("fps_cap", "60")], "For strong cards. Not tried yet."),
                ],
            },
        ],
    },
    Group {
        name: "World",
        rows: &[
            Row {
                key: "view_distance",
                label: "View distance",
                about: "How far away things are drawn. What is far but large on the screen stays.",
                choices: &[
                    c(
                        "Short",
                        &[("far_drop", "1:750,2:400,12:100,13:40,4:350"), ("far_plants", "30,3,200"), FAR_VIEW, FAR_WHOLE, ("far_least", "")],
                        "A little quicker, by about 0.7 ms a picture as reckoned. Things pop in sooner.",
                    ),
                    c(
                        "Medium",
                        &[("far_drop", MIDDLE), ("far_plants", "30,3,300"), FAR_VIEW, FAR_WHOLE, ("far_least", "")],
                        "As before 1.0.3: when the chip is busy, far trees, grass and small things go first.",
                    ),
                    c(
                        "Long",
                        &[("far_drop", MIDDLE), ("far_plants", "30,3,300"), FAR_VIEW, FAR_WHOLE, ("far_least", "0.5")],
                        "As Medium, but half of the far world stays however busy the chip is.",
                    ),
                    c(
                        "Full",
                        &[("far_drop", ""), ("far_plants", ""), ("far_view", ""), ("far_whole", ""), ("far_least", "")],
                        "Nothing is left out for its distance, as on the console. Slower.",
                    ),
                ],
            },
            Row {
                key: "textures",
                label: "Textures",
                about: "Smaller ones take less memory: for computers with 16 GB, or a card with little memory of its own.",
                choices: &[
                    c("Quarter size", &[("texture_detail", "2 levels down"), ("stream_finer", "")], ""),
                    c("Half size", &[("texture_detail", "1 level down"), ("stream_finer", "")], ""),
                    c("Full size", &[("texture_detail", ""), ("stream_finer", "")], "As before 1.0.3."),
                    c("Full size, finer far off", &[("texture_detail", ""), ("stream_finer", "0.5")], "Takes more memory."),
                ],
            },
            Row {
                key: "shadows",
                label: "Shadows of the sun",
                about: "How finely they are drawn. Takes effect at the next start.",
                choices: &[
                    c(
                        "Low",
                        &[("picture.directional_shadow_quality", ""), ("picture.world_height_shadow_quality", ""), (CONTACT, "")],
                        "As before 1.0.3.",
                    ),
                    c(
                        "Medium",
                        &[("picture.directional_shadow_quality", "low"), ("picture.world_height_shadow_quality", "1"), (CONTACT, "")],
                        "A little finer, and hills throw theirs further.",
                    ),
                    c(
                        "High",
                        &[("picture.directional_shadow_quality", "high"), ("picture.world_height_shadow_quality", "1"), (CONTACT, "1")],
                        "Finer still, and small things have a shadow where they stand. Slower.",
                    ),
                ],
            },
            Row {
                key: "room_light",
                label: "Light in rooms",
                about: "Rays are left out, and without them rooms are too dark by day. So a little of the sky's light is let in. \
                        F2 and F3 change it while you play.",
                choices: &[
                    c("Off", &[("room_light", "")], ""),
                    c("Low", &[("room_light", "0.04")], ""),
                    c("Medium", &[("room_light", "0.08")], ""),
                    c("High", &[("room_light", "0.16")], ""),
                    c("Very high", &[("room_light", "0.32")], ""),
                ],
            },
            Row {
                key: "gleam",
                label: "Reflections",
                about: "Rays are left out, and without them cars, floors and windows mirror the open sky wherever the screen does not show \
                        what they face.",
                choices: &[
                    c("Sky", &[("gleam", "")], "As before 1.0.3."),
                    c("Soft", &[("gleam", "1")], "They mirror the last picture's light on that side instead."),
                ],
            },
        ],
    },
    Group {
        name: "Other",
        rows: &[
            Row {
                key: "mouse_speed",
                label: "Mouse speed",
                about: "How far the view turns with the mouse.",
                choices: &[
                    c("0.5", &[("mouse_speed", "0.5")], ""),
                    c("0.75", &[("mouse_speed", "0.75")], ""),
                    c("1", &[("mouse_speed", "")], ""),
                    c("1.25", &[("mouse_speed", "1.25")], ""),
                    c("1.5", &[("mouse_speed", "1.5")], ""),
                    c("2", &[("mouse_speed", "2")], ""),
                ],
            },
            Row {
                key: "numbers",
                label: "Numbers on the screen",
                about: "Pictures a second, how busy the card is and the memory in use, in the upper left corner. F11 switches it while you \
                        play.",
                choices: &[c("Off", &[("perf_overlay", "")], ""), c("On", &[("perf_overlay", "1")], "")],
            },
            Row {
                key: SAFE_MODE,
                label: "Safe mode",
                about: "For a computer on which the picture stops for good, mostly at the first scene. The graphics chip then gets all its \
                        work in a single row, so that no part of it waits for another. Slower.",
                choices: &[
                    c("Off", &[("one_queue", ""), ("copy_queue", ""), ("rt_whole", ""), ("list_marks", "0")], ""),
                    c(
                        "On",
                        &[("one_queue", "1"), ("copy_queue", "0"), ("rt_whole", "1"), ("list_marks", "1")],
                        "The log then also says how far the chip came.",
                    ),
                ],
            },
        ],
    },
];

/// The row that a start after a stand of the graphics card switches on (`apps/larp` `launch.rs`).
pub const SAFE_MODE: &str = "safe_mode";

const FAR_VIEW: (&str, &str) = ("far_view", "2:12,15:100,40:250,300:600,15:60");
const FAR_WHOLE: (&str, &str) = ("far_whole", "4:48,300:8000,1500:6000,1000000:1000000,1000000:1000000");
const MIDDLE: &str = "1:1125,2:400,12:100,13:60,4:525";
const CONTACT: &str = "picture.directional_screen_space_shadow_quality";

/// The rows of all groups, one after the other: a row's number is its place here.
pub fn rows() -> impl Iterator<Item = &'static Row> {
    GROUPS.iter().flat_map(|g| g.rows)
}

pub fn row(number: usize) -> &'static Row {
    rows().nth(number).expect("one of the rows")
}

/// The number of the row the file calls `key`.
pub fn number(key: &str) -> Option<usize> {
    rows().position(|r| r.key == key)
}

/// The key of the line that says whether the window comes before every start.
const ASK: &str = "window_before_every_start";

/// What was chosen, a place for every row.
#[derive(Clone, Debug, PartialEq)]
pub struct Choices {
    /// The choice `settings.ini` amounts to; `None`: something of its own.
    given: Vec<Option<usize>>,
    /// What was chosen in its place.
    picked: Vec<Option<usize>>,
    /// The window comes before every start.
    pub ask: bool,
}

impl Choices {
    /// Nothing chosen: what `profile`, the settings as they were read, amounts to.
    pub fn of(profile: &Profile) -> Choices {
        let is = |choice: &Choice| choice.lines.iter().all(|&(key, value)| profile.says(key, value));
        let given: Vec<_> = rows().map(|r| r.choices.iter().position(is)).collect();
        Choices { picked: vec![None; given.len()], given, ask: true }
    }

    /// The same with what `file` has, if it is there; what this version does not know is left out and named.
    pub fn read(profile: &Profile, file: &Path) -> (Choices, Vec<String>) {
        let mut choices = Choices::of(profile);
        let unknown = match std::fs::read_to_string(file) {
            Ok(text) => choices.take(&text),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => vec![format!("{} could not be read: {e}", file.display())],
        };
        (choices, unknown)
    }

    fn take(&mut self, text: &str) -> Vec<String> {
        let mut unknown = Vec::new();
        for line in text.trim_start_matches('\u{feff}').lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
            let (key, value) = line.split_once('=').map_or((line, ""), |(k, v)| (k.trim(), v.trim()));
            if key == ASK {
                self.ask = value != "no";
                continue;
            }
            // (Its name up to 1.0.4.)
            let value = if key == "window" && value.eq_ignore_ascii_case("Borderless") { "Fullscreen" } else { value };
            let known = number(key).and_then(|n| Some((n, row(n).choices.iter().position(|c| c.name.eq_ignore_ascii_case(value))?)));
            match known {
                Some((n, choice)) => self.pick(n, choice),
                None => unknown.push(format!("{FILE}: \"{line}\" is not known to this version and was left out")),
            }
        }
        unknown
    }

    pub fn text(&self) -> String {
        let mut text = "# What was changed in geneva's settings window. It goes before settings.ini.\n\
                        # Take a line out to have that one as before, or delete the file to have all of them.\n"
            .to_owned();
        for (row, picked) in rows().zip(&self.picked) {
            if let Some(choice) = picked {
                text += &format!("{} = {}\n", row.key, row.choices[*choice].name);
            }
        }
        if !self.ask {
            text += &format!("{ASK} = no\n");
        }
        text
    }

    /// Writes it, through a new file put in its place; nothing chosen needs no file.
    pub fn write(&self, file: &Path) -> std::io::Result<()> {
        if self.ask && !self.changed() {
            return match std::fs::remove_file(file) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            };
        }
        if let Some(folder) = file.parent() {
            std::fs::create_dir_all(folder)?;
        }
        let new = file.with_extension("ini.new");
        std::fs::write(&new, self.text())?;
        std::fs::rename(&new, file)
    }

    /// The choice of a row now; `None`: `settings.ini` has something of its own there.
    pub fn now(&self, row: usize) -> Option<usize> {
        self.picked[row].or(self.given[row])
    }

    pub fn name(&self, number: usize) -> &'static str {
        self.now(number).map_or("as in settings.ini", |c| row(number).choices[c].name)
    }

    /// The choice called `name` for the row `key`; nothing where either is not there.
    pub fn pick_named(&mut self, key: &str, name: &str) {
        if let Some(n) = number(key)
            && let Some(choice) = row(n).choices.iter().position(|c| c.name.eq_ignore_ascii_case(name))
        {
            self.pick(n, choice);
        }
    }

    /// Whether the row `key` stands at the choice called `name`.
    pub fn is_at(&self, key: &str, name: &str) -> bool {
        number(key).is_some_and(|n| self.name(n) == name)
    }

    pub fn pick(&mut self, row: usize, choice: usize) {
        self.picked[row] = Some(choice).filter(|_| self.given[row] != Some(choice));
    }

    /// The next choice of a row, or the one before it. A row of two goes to the other one; the rest end where they end.
    pub fn step(&mut self, number: usize, on: bool) {
        let many = row(number).choices.len();
        let next = match (self.now(number), on) {
            (Some(now), _) if many == 2 => 1 - now,
            (Some(now), true) => (now + 1).min(many - 1),
            (Some(now), false) => now.saturating_sub(1),
            (None, true) => many - 1,
            (None, false) => 0,
        };
        self.pick(number, next);
    }

    pub fn is_changed(&self, row: usize) -> bool {
        self.picked[row].is_some()
    }

    pub fn changed(&self) -> bool {
        self.picked.iter().any(Option::is_some)
    }

    /// All rows as `settings.ini` has them.
    pub fn set_back(&mut self) {
        self.picked.fill(None);
    }

    /// What was chosen, for the log.
    pub fn says(&self) -> Vec<String> {
        let chosen = rows().zip(&self.picked);
        chosen.filter_map(|(row, picked)| Some(format!("{} = {}", row.key, row.choices[(*picked)?].name))).collect()
    }

    /// Puts what was chosen into the settings.
    pub fn apply(&self, profile: &mut Profile) -> Result<()> {
        for (row, picked) in rows().zip(&self.picked) {
            let Some(choice) = picked else { continue };
            for &(key, value) in row.choices[*choice].lines {
                profile.put(key, value).with_context(|| format!("{} = {}: {key}", row.key, row.choices[*choice].name))?;
            }
        }
        Ok(())
    }
}

/// This run's: what was chosen, and the file it is kept in. Without a file a change lasts for this run.
static OURS: Mutex<Option<(Choices, Option<PathBuf>)>> = Mutex::new(None);

pub fn install(choices: Choices, file: Option<PathBuf>) {
    *ours() = Some((choices, file));
}

pub fn ours() -> MutexGuard<'static, Option<(Choices, Option<PathBuf>)>> {
    OURS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Changes this run's choices, and keeps them where there is a file for them.
pub fn change(what: impl FnOnce(&mut Choices)) -> std::io::Result<()> {
    let mut ours = ours();
    let Some((choices, file)) = &mut *ours else { return Ok(()) };
    let was = choices.clone();
    what(choices);
    match file {
        Some(file) if was != *choices => choices.write(file),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn package() -> Profile {
        let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../config/arc-140t.ini");
        let text = std::fs::read_to_string(&file).unwrap();
        Profile::parse(&file, &text, None, |_, _| true).unwrap()
    }

    #[test]
    fn every_choice_is_one_the_settings_take_and_can_be_told_from_the_others() {
        for (n, row) in rows().enumerate() {
            assert_eq!(number(row.key), Some(n), "{} stands there twice", row.key);
            assert!(row.choices.len() > 1 && !row.about.is_empty());
            for (i, choice) in row.choices.iter().enumerate() {
                let mut choices = Choices::of(&package());
                choices.pick(n, i);
                let mut profile = package();
                choices.apply(&mut profile).unwrap();
                assert_eq!(Choices::of(&profile).given[n], Some(i), "{} = {}", row.key, choice.name);
                assert_eq!(row.choices.iter().filter(|c| c.name == choice.name).count(), 1);
                // The lines of all its choices are the same ones, so that none leaves something of another behind.
                let keys = |c: &Choice| c.lines.iter().map(|l| l.0).collect::<Vec<_>>();
                assert_eq!(keys(choice), keys(&row.choices[0]), "{} = {}", row.key, choice.name);
            }
        }
    }

    #[test]
    fn the_settings_of_the_package_are_a_choice_in_every_row() {
        let choices = Choices::of(&package());
        let names: Vec<_> = rows().enumerate().map(|(n, r)| (r.key, choices.name(n))).collect();
        let usual = [
            ("window", "Window"),
            ("resolution", "960 x 544"),
            ("anti_aliasing", "XeSS + medium"),
            ("sharpness", "High"),
            ("texture_sharpness", "Medium"),
            ("texture_filtering", "8x"),
            ("motion_blur", "On"),
            ("dark_edges", "Sides only"),
            ("frame_generation", "2x"),
            ("frame_limit", "30"),
            ("view_distance", "Long"),
            ("textures", "Full size, finer far off"),
            ("shadows", "Medium"),
            ("room_light", "Medium"),
            ("gleam", "Soft"),
            ("mouse_speed", "1"),
            ("numbers", "Off"),
            ("safe_mode", "Off"),
        ];
        assert_eq!(names, usual);
        assert!(!choices.changed() && choices.says().is_empty());
    }

    #[test]
    fn what_was_chosen_is_kept_and_read_again() {
        let dir = std::env::temp_dir().join(format!("geneva-choices-{}", std::process::id()));
        let file = dir.join("data").join(FILE);
        let (mut choices, unknown) = Choices::read(&package(), &file);
        assert!(unknown.is_empty() && choices == Choices::of(&package()));
        let of = |key: &str| number(key).unwrap();
        choices.pick(of("frame_generation"), 0);
        choices.step(of("resolution"), false);
        choices.step(of("window"), true);
        choices.ask = false;
        choices.write(&file).unwrap();
        let (again, unknown) = Choices::read(&package(), &file);
        assert!(unknown.is_empty() && again == choices, "{again:?}");
        let mut profile = package();
        again.apply(&mut profile).unwrap();
        assert_eq!((profile.frame_generator, profile.frame_generation), (None, None));
        assert_eq!((profile.upscaler_scale, profile.borderless, profile.present_lines), (Some(0.4333), Some(true), None));
        // Back to what the package says: nothing to keep.
        choices.step(of("resolution"), true);
        assert_eq!(choices.says(), ["window = Fullscreen", "frame_generation = Off"]);
        choices.set_back();
        choices.ask = true;
        choices.write(&file).unwrap();
        choices.write(&file).unwrap();
        assert!(!file.exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_file_of_another_version_and_settings_changed_by_hand_do_no_harm() {
        let mut choices = Choices::of(&package());
        let unknown = choices.take("\u{feff}# geneva\nresolution = 1 x 1\nrays = on\nsharpness = off\nodd line\nwindow_before_every_start = no\n");
        assert_eq!(unknown.len(), 3, "{unknown:?}");
        assert_eq!((choices.says(), choices.ask), (vec!["sharpness = Off".to_owned()], false));
        assert!(choices.take("window = Borderless\n").is_empty() && choices.is_at("window", "Fullscreen"));
        let mut profile = package();
        profile.put("last_sharp", "0.7").unwrap();
        profile.put("picture.motion_blur", "off").unwrap();
        let mut choices = Choices::of(&profile);
        let (sharp, blur) = (number("sharpness").unwrap(), number("motion_blur").unwrap());
        assert_eq!((choices.name(sharp), choices.name(blur)), ("as in settings.ini", "Off"));
        choices.step(sharp, false);
        assert_eq!(choices.name(sharp), "Off");
        choices.set_back();
        choices.apply(&mut profile).unwrap();
        assert_eq!(profile.last_sharp, Some(0.7));
    }
}
