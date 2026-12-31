//! A compute program's translation with its independent steps in another order, made ahead of the
//! run (`shader_order = <folder>`).
//!
//! The driver keeps a program's values in registers, and moves what does not fit to memory and
//! back. How many values are held at once depends on the order of steps that do not depend on
//! each other; the driver does not find that order itself in our longest programs. The files hold
//! the same steps in an order that holds fewer: nothing is left out, and every read, write,
//! barrier and lane exchange keeps its place among the others it could tell apart.
//!
//! Unlike [`crate::shader_replace`] nothing else of the translation changes: its bindings, how
//! its views are read and its meetings stay. So a file is used only for the very bytes it was made
//! from: `<hash>.order` starts with the BLAKE3 of the translation, the container follows. Where the
//! translation is another (a changed translator, another card), it is used as it is.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use larp_shader::Container;
use larp_shader::emit::HostShader;

/// The digest in front of the container.
const DIGEST: usize = 32;

/// Programs run in the other order, and files not used.
static USED: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// Puts `<hash>.order` in place of the translation's code where the folder has one made of it.
pub(crate) fn apply(hash: &str, stage: &str, host: &mut HostShader) {
    let Some(dir) = larp_core::config::active().shader_order.as_ref() else { return };
    if stage != "compute" {
        return;
    }
    let Ok(file) = std::fs::read(dir.join(format!("{hash}.order"))) else { return };
    match made_of(&file, &host.dxil) {
        Ok(code) => {
            host.dxil = code;
            let used = USED[0].fetch_add(1, Relaxed) + 1;
            tracing::info!(hash, used, "shader order: the program's steps in the order made ahead");
        }
        Err(why) => {
            let refused = USED[1].fetch_add(1, Relaxed) + 1;
            tracing::warn!(hash, refused, "shader order: {why}; the translation is used as it is");
        }
    }
}

/// The container in `file` if it was made from `translation`.
pub(crate) fn made_of(file: &[u8], translation: &[u8]) -> Result<Vec<u8>, &'static str> {
    let (digest, code) = file.split_at_checked(DIGEST).ok_or("the file is cut short")?;
    if digest != blake3::hash(translation).as_bytes() {
        return Err("made from another translation");
    }
    let container = Container::parse(code).map_err(|_| "its container does not parse")?;
    if container.size != code.len() || code[4..20] != larp_shader::emit::container_digest(code) {
        return Err("its container is damaged");
    }
    Ok(code.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A container with one empty part, its digest set.
    fn container(fill: u8) -> Vec<u8> {
        let mut c = b"DXBC".to_vec();
        c.extend([0; 16]);
        c.extend(1u32.to_le_bytes());
        c.extend(48u32.to_le_bytes());
        c.extend(1u32.to_le_bytes());
        c.extend(36u32.to_le_bytes());
        c.extend(b"SFI0");
        c.extend(4u32.to_le_bytes());
        c.extend([fill; 4]);
        let digest = larp_shader::emit::container_digest(&c);
        c[4..20].copy_from_slice(&digest);
        c
    }

    #[test]
    fn only_for_the_bytes_it_was_made_from() {
        let (was, now) = (container(1), container(2));
        let file = [&blake3::hash(&was).as_bytes()[..], &now].concat();
        assert_eq!(made_of(&file, &was), Ok(now.clone()));
        assert_eq!(made_of(&file, &now), Err("made from another translation"));
        assert_eq!(made_of(&file[..20], &was), Err("the file is cut short"));
        let mut damaged = file.clone();
        *damaged.last_mut().unwrap() ^= 1;
        assert_eq!(made_of(&damaged, &was), Err("its container is damaged"));
        assert!(made_of(&file[..file.len() - 1], &was).is_err());
    }
}
