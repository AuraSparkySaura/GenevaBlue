//! Process settings and persistent paths.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::policy::ensure_outside_repo;

pub mod player;
mod profile;
mod values;
pub use values::{beside_the_program, detail_asked};
pub use profile::{CARD_STOOD, PREVIOUS, Profile, STOOD_STILL, Waits, active, inherit, install, previous, quick_builds, unfinished_setup};

/// See [`start_again_with`].
static STARTED_AS: std::sync::OnceLock<Vec<std::ffi::OsString>> = std::sync::OnceLock::new();

/// What a start without any arguments came down to, for a title that starts itself again.
pub fn start_again_with(arguments: Vec<std::ffi::OsString>) {
    let _ = STARTED_AS.set(arguments);
}

/// The arguments this program runs by: its own, or those of [`start_again_with`].
pub fn own_arguments() -> Vec<std::ffi::OsString> {
    STARTED_AS.get().cloned().unwrap_or_else(|| std::env::args_os().skip(1).collect())
}

#[derive(Debug, Default, Clone)]
pub struct Config {
    /// The user's dump of the title (`game_dir`).
    pub game_dir: Option<PathBuf>,
    /// Root for all derived data (`cache_dir`). Always outside the
    /// repository.
    pub cache_dir: PathBuf,
    /// What titles write and must keep, persistent local storage
    /// (`data_dir`). Never inside the cache, which may be deleted at
    /// any time.
    pub data_dir: PathBuf,
}

impl Config {
    /// Resolve defaults only for missing paths.
    pub fn load() -> Result<Self> {
        let p = active();
        let cache_dir = p.cache_dir.clone().map_or_else(|| default_dir("cache"), Ok)?;
        let data_dir = p.data_dir.clone().map_or_else(|| default_dir("data"), Ok)?;
        Ok(Config { game_dir: p.game_dir.clone(), cache_dir, data_dir })
    }

    /// Returns `<cache>/<sub>`, creating it, after checking that it is outside the source tree.
    pub fn cache_subdir(&self, sub: &str) -> Result<PathBuf> {
        subdir(&self.cache_dir, sub)
    }

    /// Returns `<data>/<sub>`, creating it, after checking that it is outside the source tree.
    pub fn data_subdir(&self, sub: &str) -> Result<PathBuf> {
        subdir(&self.data_dir, sub)
    }
}

fn subdir(root: &Path, sub: &str) -> Result<PathBuf> {
    let dir = root.join(sub);
    ensure_outside_repo(&dir)?;
    std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    Ok(dir)
}

/// `%LOCALAPPDATA%/geneva/<name>` (elsewhere the XDG or home cache): a folder of its own, not the one other builds of the layer use.
fn default_dir(name: &str) -> Result<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA")
        .or_else(|| std::env::var_os("XDG_CACHE_HOME"))
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))
        .context("cannot determine a user directory: name cache_dir and data_dir in the settings file")?;
    Ok(base.join("geneva").join(name))
}
