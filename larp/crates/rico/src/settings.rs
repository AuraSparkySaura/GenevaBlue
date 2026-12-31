//! geneva (20 Dec 2026): RICO's settings as plain values. In PengVIn they are part of its settings file
//! (read with serde and shown in its launcher); here the layer makes them from its own settings and hands
//! them over with [`install`] before [`crate::keyboard_events::start`]. Until then the defaults hold.

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

/// A file named in the settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place(PathBuf);

impl Place {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self(path.into())
    }
}

impl AsRef<Path> for Place {
    fn as_ref(&self) -> &Path {
        &self.0
    }
}

impl fmt::Display for Place {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0.display())
    }
}

#[derive(Debug, Clone)]
pub struct Settings {
    pub keyboard_mouse: bool,
    pub style: Style,
    pub key_binds: KeyBinds,
    pub mouse_tune: Option<Place>,
    pub rico: Rico,
}

impl Default for Settings {
    fn default() -> Self {
        Self { keyboard_mouse: true, style: Style::First, key_binds: KeyBinds::BuiltIn, mouse_tune: None, rico: Rico::default() }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    /// One key a job, picked by the situation (`config/key-binds.first.txt`).
    First,
    /// The usual PC keys of driving games.
    Second,
}

#[derive(Debug, Clone, PartialEq)]
pub enum KeyBinds {
    BuiltIn,
    File(Place),
    Keys(DeepBinds),
}

#[derive(Debug, Clone, PartialEq)]
pub struct DeepBinds {
    spec: String,
    pub(crate) keys: Vec<(u32, Vec<u32>)>,
    pub(crate) moves: [u32; 4],
    pub(crate) partial: u32,
}

impl DeepBinds {
    pub fn actions(&self) -> String {
        let mut text = String::new();
        for (key, actions) in self.spec.split(';').filter_map(|entry| entry.split_once('=')) {
            for action in actions.split(',').map(str::trim).filter(|name| !name.is_empty()) {
                if !action.starts_with("INPUT_")
                    && !action.starts_with("0x")
                    && crate::keyboard_events::movement(action).is_none()
                    && action != crate::keyboard_events::PARTIAL_PRESS.0
                {
                    text.push_str("INPUT_");
                }
                text.push_str(action);
                text.push_str(" = ");
                text.push_str(key.trim());
                text.push('\n');
            }
        }
        text
    }

    pub fn parse(spec: &str) -> Result<Self, String> {
        let (keys, moves, partial) = crate::keyboard_events::parse_deep_binds(spec)?;
        Ok(Self { spec: spec.to_owned(), keys, moves, partial })
    }
}

/// The keyboard event gets the initial deflection, but later steps require a paired pad.
/// The host publishes readiness from its input poll before the next press.
#[derive(Debug, Clone)]
pub struct SteerRamp {
    ms: f32,
    /// The share of full lock a key gives at once.
    from: f32,
    ready: Option<Arc<AtomicBool>>,
}

impl Default for SteerRamp {
    fn default() -> Self {
        Self { ms: 0.0, from: 0.28, ready: None }
    }
}

impl SteerRamp {
    pub fn new(ms: f32) -> Option<Self> {
        (ms.is_finite() && ms >= 0.0).then_some(Self { ms, ready: None, ..Self::default() })
    }

    /// The same ramp from another first bite, in per cent of full lock.
    pub fn from_pct(mut self, pct: u32) -> Self {
        self.from = pct.clamp(1, 100) as f32 / 100.0;
        self
    }

    /// The share of full lock a key gives at once.
    pub fn bite(&self) -> f32 {
        self.from
    }

    pub fn driving(ms: u32) -> Self {
        Self { ms: ms as f32, ready: (ms != 0).then(|| Arc::new(AtomicBool::new(false))), ..Self::default() }
    }

    pub fn set_driving(&self, ready: bool) -> bool {
        let Some(state) = &self.ready else { return false };
        state.store(ready, Ordering::Relaxed);
        ready
    }

    pub fn get(&self) -> f32 {
        if self.ready.as_ref().is_some_and(|r| !r.load(Ordering::Relaxed)) { 0.0 } else { self.ms }
    }
}

#[derive(Debug, Clone)]
pub struct Rico {
    /// Logs the input actions each screen reads.
    pub listen: bool,
    /// In play, the arrow keys press the d-pad instead of acting as keys. Menus are unchanged.
    pub arrows_dpad: bool,
    /// Milliseconds keyboard steering takes from its first bite (28% unless told) to full lock; 0 is off.
    pub steer_ramp_ms: SteerRamp,
    /// In menus, moving the mouse steps the selection like d-pad presses.
    pub menu_mouse_step: bool,
}

impl Default for Rico {
    fn default() -> Self {
        Self { listen: false, arrows_dpad: true, steer_ramp_ms: SteerRamp::default(), menu_mouse_step: false }
    }
}

static SETTINGS: OnceLock<Settings> = OnceLock::new();

/// Sets the settings; the first call holds (a later one is left out, as nothing may change them once
/// the title runs).
pub fn install(settings: Settings) {
    let _ = SETTINGS.set(settings);
}

pub fn settings() -> &'static Settings {
    SETTINGS.get_or_init(Settings::default)
}
