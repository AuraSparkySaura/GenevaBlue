//! geneva (22 Dec 2026): a second version of some compute programs, held ready beside the first.
//!
//! `arc_twins = <folder>` with `<hash>.compute.dxil` files. The console's programs are translated at 32
//! lanes, the console's own width. This card runs them so at the price of half its registers a lane, and a
//! long program then keeps its values in memory: of 38.6 ms of compute a frame 17.9 were in programs that
//! did more of that than work of their own. A program that asks nothing of another lane, or only of its
//! own four, gives the same at 16, in less than half the code and with few values or none in memory.
//!
//! `arc_twins_when = trial`: bound only while the trial flag `twins` is on, so that the title's own frames
//! say which is faster; else always. A twin stands only where its saved build is on disk (`larp build
//! <hash>` makes both): the driver takes half a minute for some, and the title would wait for it.
//!
//! (23 Dec 2026) `<hash>.<group>.compute.dxil`: the same for programs that do ask other lanes, translated as
//! a console wave of four host waves of 16, each on its own (`larp translate --small-waves`). Those are bound
//! whatever `arc_twins_when` says, but while the trial flag `no_<group>` is on: a trial then has the first
//! version back for its frames, and the pictures of both show whether they are the same.
//!
//! (24 Dec 2026) A group whose name begins with `try`: programs not shown to give the same yet. Bound only
//! while the trial flag of the group's own name is on: a trial shows both pictures and what each takes, and
//! outside of it the title never runs them.
//!
//! (27 Dec 2026) `forms_list = <file>`: second versions made here, from the player's own copy of the title, with
//! nothing to hand on but a list. A line is a program's hash, its group, and how it is made: `n` narrow (host waves of
//! 16), `nl` narrow with its reads left where the console's program has them (`larp_shader::emit::EARLY_READS`), `np`
//! the same without the shorter forms (`SHORT_FORMS`), `nt` as `nl` but reading its views as an older hand-written first
//! version does (`LIST_PAIRS`), `ws` as wide as the first with sound numbers
//! (`larp_shader::emit::with_sound_numbers`), `ns` narrow with sound numbers. Each is translated once, kept in the shader cache beside the first and compiled where the title is held at its first
//! screen anyway; a listed one with no saved build in play waits for the next start ([`may_build`]). A file of the
//! folder goes before a line of the list. A group whose name begins with `step` is for a card that runs the two
//! waves of a group in step (`larp_shader::emit::host_in_step`) and is left alone on any other.
//!
//! (31 Dec 2026) `forms_alone = 1`: where a second version stands in the first one's place for the whole run, the first
//! is not compiled at all, only where the driver refuses the second. Of the 5,101 seconds of compiling a start with an
//! empty cache took (six threads, 14 minutes on an Arc 140T), 1,449 were the first versions of 343 such programs, two of
//! them three minutes each. The trial flags `no_<group>` have nothing to go back to then.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, LazyLock};

use windows::Win32::Graphics::Direct3D12::ID3D12PipelineState;

use crate::shader_cache::Second;

/// A build without the title (`super::alone`): twins are compiled there.
pub(super) static BUILDING: AtomicBool = AtomicBool::new(false);

/// The hash a twin's file is for, and its group.
fn hash_of(file: &str) -> Option<(&str, Option<&str>)> {
    let name = file.strip_suffix(".compute.dxil")?;
    let (hash, group) = name.split_once('.').map_or((name, None), |(h, g)| (h, Some(g)));
    let named = group.is_none_or(|g| !g.is_empty() && g.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit()));
    (named && hash.len() == 16 && hash.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'))).then_some((hash, group))
}

/// When a second version is bound.
#[derive(Clone, Debug, PartialEq, Eq)]
enum When {
    /// As `arc_twins_when` says.
    Asked,
    /// But while this trial flag is on.
    Not(Arc<str>),
    /// Only while this one is.
    Only(Arc<str>),
}

/// The programs `text` lists, with the group and the way each second version is made, and the numbers (from 1) of the
/// lines that say none. A `#` begins a comment.
fn parse_forms(text: &str) -> (HashMap<String, (String, Second)>, Vec<usize>) {
    let (mut listed, mut bad) = (HashMap::new(), Vec::new());
    for (n, line) in text.strip_prefix('\u{feff}').unwrap_or(text).lines().enumerate() {
        let words: Vec<&str> = line.split('#').next().unwrap_or_default().split_whitespace().collect();
        let make = |how: &str| match how {
            "n" => Some(Second::Narrow),
            "nl" => Some(Second::NarrowLate),
            "np" => Some(Second::NarrowPlain),
            "nt" => Some(Second::NarrowTables),
            "ns" => Some(Second::NarrowSound),
            "ws" => Some(Second::WideSound),
            _ => None,
        };
        match words.as_slice() {
            [] => {}
            [hash, group, how] => match (hash_of(&format!("{hash}.{group}.compute.dxil")), make(how)) {
                (Some(_), Some(make)) => {
                    listed.insert((*hash).to_owned(), ((*group).to_owned(), make));
                }
                _ => bad.push(n + 1),
            },
            _ => bad.push(n + 1),
        }
    }
    (listed, bad)
}

static LISTED: LazyLock<HashMap<String, (String, Second)>> = LazyLock::new(|| {
    let Some(file) = larp_core::config::active().forms_list.clone() else { return HashMap::new() };
    let text = match std::fs::read_to_string(&file) {
        Ok(text) => text,
        Err(e) => {
            tracing::warn!(error = %e, file = %file.display(), "forms_list: the file cannot be read, no second versions of it");
            return HashMap::new();
        }
    };
    let (listed, bad) = parse_forms(&text);
    if !bad.is_empty() {
        tracing::warn!(count = bad.len(), first = ?&bad[..bad.len().min(5)], file = %file.display(), "forms_list: lines that are not `<hash> <group> <n|nl|np|nt|ns|ws>`, left out");
    }
    tracing::info!(programs = listed.len(), file = %file.display(), "forms_list: second versions of compute programs, made here");
    listed
});

/// The fewest lanes a wave of the card has (`crate::host` says it once the device is made).
pub(crate) static LEAST_LANES: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// Whether the card runs a program in waves of 16 where the console's 64 lanes are two waves of 32: a narrow form is
/// made for such a card alone.
fn narrow_waves() -> bool {
    static SAID: std::sync::Once = std::sync::Once::new();
    let least = LEAST_LANES.load(Relaxed);
    let can = (1..=16).contains(&least) && larp_shader::emit::host_uses_wave32();
    if !can {
        SAID.call_once(|| tracing::info!(least, "forms_list: the card has no waves of 16, its narrow forms are left out"));
    }
    can
}

/// Whether a second version whose saved build is missing is compiled now: by the offline builder, and while the title
/// is held at its first screens for its programs. In play the title would wait for it, up to half a minute.
pub(super) fn may_build() -> bool {
    BUILDING.load(Relaxed) || super::make::holding_input() || !super::make::phases_built()
}

impl When {
    fn of(group: Option<&str>) -> When {
        match group {
            None => When::Asked,
            Some(g) if g.starts_with("try") => When::Only(g.into()),
            Some(g) => When::Not(format!("no_{g}").into()),
        }
    }
}

/// A second version's code, and when it is bound.
#[derive(Clone)]
pub(super) struct Code {
    pub(super) dxil: Arc<[u8]>,
    when: When,
}

impl Code {
    /// Whether it is compiled alone, without the first version (`forms_alone`): not where a trial decides which of the two is bound.
    pub(super) fn alone(&self) -> bool {
        static ON: LazyLock<bool> = LazyLock::new(|| {
            let on = larp_core::config::active().forms_alone.unwrap_or(false);
            if on {
                tracing::info!("second versions of compute programs are compiled without the first ones (forms_alone=1): the flags no_<group> do nothing");
            }
            on
        });
        self.stays() && *ON
    }

    /// Whether it is the one bound but for a trial of its group.
    fn stays(&self) -> bool {
        matches!(self.when, When::Not(_))
    }
}

/// A second version made.
pub(super) struct Twin {
    pub(super) pso: ID3D12PipelineState,
    when: When,
}

impl Twin {
    pub(super) fn new(pso: ID3D12PipelineState, code: &Code) -> Twin {
        Twin { pso, when: code.when.clone() }
    }

    /// Whether it is bound now.
    pub(super) fn on(&self) -> bool {
        static TRIAL: LazyLock<bool> =
            LazyLock::new(|| larp_core::config::active().arc_twins_when.as_deref() == Some("trial"));
        match &self.when {
            When::Not(flag) => !crate::trial::flag(flag),
            When::Only(flag) => crate::trial::flag(flag),
            When::Asked => !*TRIAL || crate::trial::flag("twins"),
        }
    }
}

static CODE: LazyLock<HashMap<String, Code>> = LazyLock::new(|| {
    let Some(folder) = larp_core::config::active().arc_twins.clone() else { return HashMap::new() };
    let files = match std::fs::read_dir(&folder) {
        Ok(files) => files,
        Err(e) => {
            tracing::warn!(error = %e, folder = %folder.display(), "arc.twins: the folder cannot be read, no twins");
            return HashMap::new();
        }
    };
    let found: HashMap<_, _> = files
        .flatten()
        .filter_map(|f| {
            let name = f.file_name().into_string().ok()?;
            let dxil = std::fs::read(f.path()).ok().filter(|c| c.starts_with(b"DXBC"))?;
            let (hash, group) = hash_of(&name)?;
            Some((hash.to_owned(), Code { dxil: dxil.into(), when: When::of(group) }))
        })
        .collect();
    tracing::info!(programs = found.len(), "arc.twins: second versions of compute programs");
    found
});

/// Whether the compute program `hash` has a second version.
pub(super) fn known(hash: &str) -> bool {
    CODE.contains_key(hash) || LISTED.contains_key(hash)
}

/// The second version's code of the compute program `shader`.
pub(super) fn code(shader: &super::Shader) -> Option<Code> {
    if let Some(code) = CODE.get(&shader.hash) {
        let steps = matches!(&code.when, When::Not(flag) if flag.starts_with("no_step"));
        return (!steps || larp_shader::emit::host_in_step()).then(|| code.clone());
    }
    listed(&shader.hash, &shader.container)
}

/// The second version `forms_list` asks for of the compute program `hash`, made or from the shader cache.
fn listed(hash: &str, container: &[u8]) -> Option<Code> {
    let (group, make) = LISTED.get(hash)?;
    if *make != Second::WideSound && !narrow_waves() {
        return None;
    }
    match crate::shader_cache::host_shader_second(container, *make) {
        Ok(host) => Some(Code { dxil: host.dxil.into(), when: When::of(Some(group)) }),
        Err(e) => {
            tracing::warn!(hash, error = %e, "forms_list: no second version of this program");
            None
        }
    }
}

/// For the offline looks (`super::alone`): makes the listed second version of `container`, or `None` where the list has none.
pub(super) fn ahead(hash: &str, container: &[u8]) -> Option<bool> {
    if CODE.contains_key(hash) || !LISTED.contains_key(hash) {
        return None;
    }
    Some(listed(hash, container).is_some())
}

#[test]
fn a_line_of_the_forms_list_says_how_a_program_is_made() {
    let (listed, bad) = parse_forms("# made 27 Dec\n71883e40620a567a all16 n\n00167d58cc5a78d7 sound ws # wide\n\n71883e40620a567a all16\n0 all16 n\n00167d58cc5a78d7 sound x\n");
    assert_eq!(listed.len(), 2);
    assert_eq!(listed["71883e40620a567a"], ("all16".to_owned(), Second::Narrow));
    assert_eq!(listed["00167d58cc5a78d7"], ("sound".to_owned(), Second::WideSound));
    assert_eq!(bad, [5, 6, 7]);
}

#[test]
fn a_group_says_when_its_programs_are_bound() {
    assert_eq!(When::of(None), When::Asked);
    assert_eq!(When::of(Some("sun16")), When::Not("no_sun16".into()));
    assert_eq!(When::of(Some("trycull16")), When::Only("trycull16".into()));
}

#[test]
fn only_a_second_version_in_use_can_stand_alone() {
    let code = |group: Option<&str>| Code { dxil: Arc::from([0u8].as_slice()), when: When::of(group) };
    assert!(code(Some("sun16")).stays());
    assert!(!code(Some("trycull16")).stays());
    assert!(!code(None).stays());
}

#[test]
fn only_a_compute_program_s_own_name_is_taken() {
    assert_eq!(hash_of("71883e40620a567a.compute.dxil"), Some(("71883e40620a567a", None)));
    assert_eq!(hash_of("71883e40620a567a.sun16.compute.dxil"), Some(("71883e40620a567a", Some("sun16"))));
    for other in [
        "71883e40620a567a.pixel.dxil",
        "71883E40620A567A.compute.dxil",
        "71883e40620a567.compute.dxil",
        "a.dxil",
        "71883e40620a567a..compute.dxil",
        "71883e40620a567a.Sun.compute.dxil",
        "71883e40620a567a.a.b.compute.dxil",
    ] {
        assert_eq!(hash_of(other), None, "{other}");
    }
}
