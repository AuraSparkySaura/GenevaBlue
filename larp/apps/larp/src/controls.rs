//! geneva (20 Dec 2026): RICO, the keyboard and mouse scheme of the PengVIn project (`rico`), switched on
//! with `rico = 1` in the settings. It works on the title's own input system (see the crate), so it goes
//! in only on the build its places were checked on, and before any title thread runs. Without it the
//! layer's own keys stay (`larp-hle` gameinput: the stand-in pad).

use rico::prompts::{CodeOffset, HookOffsets, PointerOffset};
use rico::settings::{KeyBinds, Place, Rico, Settings, Style};

/// The build RICO's places are for (PengVIn's `RETAIL_BLAKE3`).
const RETAIL: &str = "b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93";
/// Where the key-cap pictures go in (PengVIn's `RETAIL_KEY_PROMPTS`).
const KEY_PROMPTS: HookOffsets = HookOffsets { movie_address_builder: PointerOffset(0x62f_3388), string_assign: CodeOffset(0xeb_ba60) };

fn off() {
    rico::settings::install(Settings { keyboard_mouse: false, ..Settings::default() });
}

/// Starts RICO where the settings ask for it and the build is the one it knows.
pub(crate) fn install(hash: &str, image: &larp_loader::LoadedImage) {
    let cfg = larp_core::config::active();
    if !cfg.rico.unwrap_or(false) {
        off();
        return;
    }
    if !cfg.mouse.unwrap_or(false) {
        larp_core::outln!("controls       RICO is left off: it needs the keyboard and mouse play (mouse = 1)");
        off();
        return;
    }
    if !hash.eq_ignore_ascii_case(RETAIL) {
        larp_core::outln!("controls       RICO is left off: its places are for the retail build, not this one");
        off();
        return;
    }
    let style = match cfg.rico_style.as_deref() {
        Some("second") => Style::Second,
        _ => Style::First,
    };
    let steer_ms = cfg.rico_steer_ms.unwrap_or(0);
    let steer_from = cfg.rico_steer_from.unwrap_or(28);
    rico::settings::install(Settings {
        keyboard_mouse: true,
        style,
        key_binds: cfg.rico_binds.clone().map_or(KeyBinds::BuiltIn, |file| KeyBinds::File(Place::new(file))),
        mouse_tune: cfg.rico_mouse_tune.clone().map(Place::new),
        rico: Rico {
            listen: cfg.rico_listen.unwrap_or(false),
            steer_ramp_ms: rico::settings::SteerRamp::driving(steer_ms).from_pct(steer_from),
            ..Rico::default()
        },
    });
    if steer_ms > 0 {
        larp_core::outln!("controls       keyboard steering from {steer_from}% to full in {steer_ms} ms when the driving pad is paired");
    }
    let base = image.base();
    rico::keyboard_events::start(base);
    let binds = match &cfg.rico_binds {
        Some(file) => file.display().to_string(),
        None => "built in".to_owned(),
    };
    larp_core::outln!("controls       RICO keyboard and mouse ({style:?} style, key binds: {binds})");
    const EXECUTE: u32 = 0x2000_0000;
    let info = image.info();
    let sections = info
        .sections
        .iter()
        .map(|s| rico::image::Section { rva: s.rva..s.rva.saturating_add(s.virtual_size), code: s.characteristics & EXECUTE != 0 })
        .collect();
    let mapped = rico::image::Image::new(base, info.size_of_image, sections);
    // SAFETY: the build is the retail one these places were checked on; the image is bound and no title
    // thread runs yet.
    match unsafe { rico::prompts::hook::install(&mapped, KEY_PROMPTS) } {
        Ok(()) => larp_core::outln!("prompts        RICO key caps: hook placed"),
        Err(refused) => larp_core::outln!("prompts        controller pictures stay: {refused}"),
    }
    // geneva (24 Dec 2026): the cursor on menus and the map (`menu_mouse = 1`), adapted
    // from Darner's (GPL-3.0-or-later).
    // SAFETY: as above: the retail build, and no title thread runs yet.
    if cfg.menu_mouse.unwrap_or(false) && unsafe { larp_hle::modules::gameinput::menumouse::install(base) } {
        larp_core::outln!("controls       cursor on menus and the map (menu_mouse = 0 turns it off)");
    }
}
