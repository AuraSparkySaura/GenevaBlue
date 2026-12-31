//! RICO (Responsive Input Controls Overhaul), from the PengVIn project (GPL-3.0-or-later), commit bd66bedc of
//! 19 December 2026 (`crates/rico` with `config/key-binds.first.txt`, `native-keys.default.txt`,
//! `mouse-tune.txt` and `KEYBINDS.txt`).
//!
//! Changed here on 20 December 2026, to run on a Windows host: the calls into PengVIn's runtime go to
//! stand-ins of the same names and signatures (`host.rs`); the settings are plain values a host installs
//! (`settings.rs`, without the settings file and launcher parts); the hardware watchpoints of the listen
//! diagnosis are not there (`keyboard_events/listen/watch.rs`); the test of the made-up thread block is
//! left out on Windows; `keyboard_events::relayed` is new. Everything else is as it came.
//!
//! Works only on the **title's** memory and code and the Windows API, never on the runtime's internals;
//! a runtime reaches it through `keyboard_events::start(image_base)` and the flags it exports.
//!
//! Credits: the key-cap art follows a prompt sheet by PRBC; the retail build's prompt offsets come
//! from PengVIn-AMD.

#![warn(clippy::undocumented_unsafe_blocks)]

pub mod gfx;
pub(crate) mod host;
pub(crate) mod hooks;
pub mod image;
pub mod keyboard_events;
pub mod mouse_tune;
pub mod pad;
pub mod path;
pub mod prompts;
pub mod settings;
pub mod turn;

#[must_use]
pub fn enabled() -> bool {
    settings::settings().keyboard_mouse
}
