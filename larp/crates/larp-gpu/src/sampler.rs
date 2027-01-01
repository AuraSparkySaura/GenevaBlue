//! Samplers as the host describes them, from the console's sampler
//! description (`CreateSamplerX`), which names the hardware's sampler
//! fields. (Immediate samplers in shader code come decoded with the
//! translation.)
//!
//! geneva (1 Jan 2027): how fine the textures of surfaces are taken. The title enlarges its picture, so it asks for finer levels than the
//! size it draws at needs: log2(drawn / output) - 1, two levels at 960x544. The console's samplers have two level biases and the hardware
//! adds both; the title writes this one into the second (word 12) and leaves the first at 0. Until now only the first was read, and every
//! surface was as soft as a picture of 960x544 has it. `finer_textures = <0 to 1>`: log2(drawn / output), which is what Intel advises for
//! XeSS, and this part of the title's further level; not set: none of it, as before. The flags `textures_off`, `textures_0`,
//! `textures_half` and `textures_1` stand for the same in trials. (The title loads levels for the size it draws at, one to two texels for
//! a drawn point, whatever this bias is: farther away only a part of it is there. `stream_finer`, `crate::cardmem::texture_reach`.)
//!
//! `surface_filter = <8 or 16>`: the same surfaces are filtered over at least that many texels where they are seen at a low angle; the
//! title asks for 2 to 8 there, and roads and floors went soft a few metres away. Flags: `filter_title`, `filter_8`, `filter_16`. A
//! sampler of one tap that does not smooth on the console is a point sampler here as well. (Both after VODKA and larp-more-better.)

use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering::Relaxed};
use windows::Win32::Graphics::Direct3D12::*;

/// The fields both forms share.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Fields {
    /// Point 0, bilinear 1, anisotropic point 2, anisotropic bilinear 3.
    mag: u32,
    min: u32,
    /// None 0, point 1, linear 2.
    mip: u32,
    /// Plain 0, minimum 1, maximum 2.
    mode: u32,
    /// Host address modes.
    address: [u32; 3],
    anisotropy: u32,
    /// Host comparison function.
    compare: u32,
    min_lod: f32,
    max_lod: f32,
    bias: f32,
    border: [f32; 4],
}

impl Fields {
    fn host(&self) -> D3D12_SAMPLER_DESC {
        let linear = |f: u32| u32::from(f == 1 || f == 3);
        // Anisotropic point with one tap reads one texel; as an anisotropic sampler the host would smooth it.
        let one_tap = self.mag == 2 && self.min == 2 && self.anisotropy <= 1;
        let aniso = !one_tap && (self.mag >= 2 || self.min >= 2);
        // The console compares when the instruction says so, with the
        // sampler's function; the host needs a comparison sampler for that.
        // A sampler given a real test (less ... greater-or-equal) is one;
        // never, always and none are plain samplers.
        const LESS: u32 = 2;
        const GREATER_EQUAL: u32 = 7;
        let compares = (LESS..=GREATER_EQUAL).contains(&self.compare);
        let reduction = match self.mode {
            1 => 2,
            2 => 3,
            _ => u32::from(compares),
        };
        let filter = if aniso {
            0x55
        } else {
            linear(self.min) << 4 | linear(self.mag) << 2 | u32::from(self.mip == 2)
        };
        D3D12_SAMPLER_DESC {
            Filter: D3D12_FILTER((reduction << 7 | filter) as i32),
            AddressU: D3D12_TEXTURE_ADDRESS_MODE(self.address[0] as i32),
            AddressV: D3D12_TEXTURE_ADDRESS_MODE(self.address[1] as i32),
            AddressW: D3D12_TEXTURE_ADDRESS_MODE(self.address[2] as i32),
            MipLODBias: self.bias,
            MaxAnisotropy: if aniso {
                self.anisotropy.clamp(1, 16)
            } else {
                1
            },
            ComparisonFunc: D3D12_COMPARISON_FUNC(self.compare.max(1) as i32),
            BorderColor: self.border,
            MinLOD: self.min_lod,
            // Without a mip filter the console samples mip 0 only.
            MaxLOD: if self.mip == 0 {
                self.min_lod
            } else {
                self.max_lod
            },
        }
    }
}

/// What a flag asks for in place of `finer_textures`.
const FLAGS: [(&str, Option<f32>); 4] =
    [("textures_off", None), ("textures_0", Some(0.0)), ("textures_half", Some(0.5)), ("textures_1", Some(1.0))];

fn finer() -> Option<f32> {
    match FLAGS.iter().find(|(name, _)| crate::trial::flag(name)) {
        Some((_, share)) => *share,
        None => larp_core::config::active().finer_textures,
    }
}

/// The same for `surface_filter`: 0 where the title's own ratio stays.
const RATIOS: [(&str, u32); 3] = [("filter_title", 0), ("filter_8", 8), ("filter_16", 16)];

fn ratio() -> u32 {
    match RATIOS.iter().find(|(name, _)| crate::trial::flag(name)) {
        Some((_, ratio)) => *ratio,
        None => larp_core::config::active().surface_filter.unwrap_or(0),
    }
}

/// The ratio of a sampler that has `own` from the title and filters so at all (`anisotropic`), with `asked` the least there is to be.
fn raised(anisotropic: bool, own: u32, asked: u32) -> u32 {
    if anisotropic && own >= 2 { own.max(asked).min(16) } else { own }
}

/// The host's level bias for the console's two.
fn level_bias(first: f32, second: f32, finer: Option<f32>) -> f32 {
    let number = |v: f32| if v.is_finite() { v } else { 0.0 };
    let (first, second) = (number(first), number(second));
    let second = match finer {
        None => 0.0,
        Some(share) if second < 0.0 => (second + 1.0 - share).min(0.0),
        Some(_) => second,
    };
    (first + second).clamp(D3D12_MIP_LOD_BIAS_MIN, D3D12_MIP_LOD_BIAS_MAX)
}

/// The title's description as it is kept: both its biases in the place of the first. (Kept like this, and not reckoned when the host's
/// sampler is made: one that is described as before is taken for the same one and not made again.)
pub(crate) fn taken(mut words: [u32; 27]) -> [u32; 27] {
    static SAID: AtomicU32 = AtomicU32::new(u32::MAX);
    let [first, second] = [words[11], words[12]].map(f32::from_bits);
    let bias = level_bias(first, second, finer());
    if second != 0.0 && SAID.swap(bias.to_bits(), Relaxed) != bias.to_bits() {
        tracing::info!(asked = second, taken = bias, "samplers: the title asks for finer levels for its enlarged picture (finer_textures)");
    }
    (words[11], words[12]) = (bias.to_bits(), 0);
    let anisotropic = words[1] >= 2 || words[2] >= 2;
    static RATIOS_SEEN: AtomicU32 = AtomicU32::new(0);
    if anisotropic && RATIOS_SEEN.fetch_or(1 << words[13].min(31), Relaxed) >> words[13].min(31) & 1 == 0 {
        tracing::info!(own = words[13], least = ratio(), bias = second, "samplers: a ratio the title filters surfaces with at low angles (surface_filter)");
    }
    words[13] = raised(anisotropic, words[13], ratio());
    words
}

/// Where the title keeps the bias its samplers were made with last (0: not known), and what was asked of them here then.
static TITLES: AtomicUsize = AtomicUsize::new(0);
static ASKED: AtomicU64 = AtomicU64::new(0);

/// `finer` and `ratio` as one number; no share has the bits of the other.
fn number_of(finer: Option<f32>, ratio: u32) -> u64 {
    u64::from(finer.map_or(u32::MAX, f32::to_bits)) << 32 | u64::from(ratio)
}

/// `address`: the title's f32, in its mapped image for as long as the process lives. Call before the title runs.
pub fn title_keeps_its_bias_at(address: usize) {
    ASKED.store(number_of(finer(), ratio()), Relaxed);
    TITLES.store(address, Relaxed);
}

/// A flag may have changed. Where textures are to be taken otherwise from now on, the title makes its samplers anew: it does that at a
/// picture whose bias is not the one it keeps, so the one it keeps is changed in its last bit.
pub(crate) fn flags_changed() {
    let at = TITLES.load(Relaxed);
    let now = number_of(finer(), ratio());
    if at == 0 || ASKED.swap(now, Relaxed) == now {
        return;
    }
    // SAFETY: an aligned f32 of the mapped image's data (`title_keeps_its_bias_at`); the title reads and writes it whole, as this does.
    unsafe { &*(at as *const AtomicU32) }.fetch_xor(1, Relaxed);
}

/// The console's sampler description (27 words): flags, magnification,
/// minification, mip and depth filters, filter mode, three address modes,
/// minimum and maximum LOD, LOD bias, secondary bias, anisotropy, its bias
/// and threshold, comparison, border color, then tuning words.
pub(crate) fn console(words: &[u32; 27]) -> D3D12_SAMPLER_DESC {
    let f = |i: usize| f32::from_bits(words[i]);
    Fields {
        mag: words[1],
        min: words[2],
        mip: words[3],
        mode: words[5],
        address: [words[6], words[7], words[8]],
        min_lod: f(9),
        max_lod: f(10),
        bias: f(11),
        anisotropy: words[13],
        compare: words[16],
        border: [f(17), f(18), f(19), f(20)],
    }
    .host()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_title_s_finer_levels_are_taken_as_far_as_asked() {
        // 960x544, 832x464 and 1280x720 of 1920x1080: log2 of the part, less 1.
        for part in [0.5f32, 832.0 / 1920.0, 2.0 / 3.0] {
            let title = part.log2() - 1.0;
            assert_eq!(level_bias(0.0, title, Some(1.0)), title);
            assert!((level_bias(0.0, title, Some(0.0)) - part.log2()).abs() < 1e-6);
            assert!((level_bias(0.0, title, Some(0.5)) - (title + 0.5)).abs() < 1e-6);
            assert_eq!(level_bias(0.0, title, None), 0.0);
        }
        // Never coarser than without, and what is no bias of an upscaler stays.
        assert_eq!(level_bias(0.0, -0.4, Some(0.0)), 0.0);
        assert_eq!((level_bias(-0.5, 0.0, Some(0.5)), level_bias(-0.5, 0.0, None), level_bias(0.25, 0.5, Some(0.0))), (-0.5, -0.5, 0.75));
        assert_eq!((level_bias(f32::NAN, -2.0, Some(1.0)), level_bias(0.0, f32::INFINITY, Some(1.0))), (-2.0, 0.0));
        assert_eq!(level_bias(-15.5, -2.0, Some(1.0)), D3D12_MIP_LOD_BIAS_MIN);
    }

    #[test]
    fn a_sampler_is_kept_with_one_bias_and_nothing_else_of_it_changes() {
        let mut words: [u32; 27] = std::array::from_fn(|i| i as u32);
        (words[11], words[12]) = (0, (-2.0f32).to_bits());
        let kept = taken(words);
        // (The test's settings name no share: as before.)
        assert_eq!((kept[11], kept[12]), (0.0f32.to_bits(), 0));
        let others = |w: &[u32; 27]| w.iter().enumerate().filter(|(i, _)| !(11..=12).contains(i)).map(|(_, v)| *v).collect::<Vec<_>>();
        assert_eq!(others(&kept), others(&words));
        assert_eq!(console(&kept).MipLODBias, 0.0);
        words[11] = (-1.5f32).to_bits();
        assert_eq!(console(&taken(words)).MipLODBias, -1.5);
        assert_ne!(number_of(None, 0), number_of(Some(1.0), 0));
        assert_ne!(number_of(Some(0.5), 8), number_of(Some(0.5), 16));
    }

    #[test]
    fn surfaces_keep_their_ratio_or_get_a_higher_one_and_one_tap_is_a_point() {
        assert_eq!([raised(true, 2, 8), raised(true, 8, 0), raised(true, 16, 8), raised(true, 4, 16)], [8, 8, 16, 16]);
        // What does not smooth over several texels is left as it is.
        assert_eq!([raised(true, 1, 16), raised(false, 4, 16), raised(true, 0, 8)], [1, 4, 0]);
        let mut words = [0u32; 27];
        (words[1], words[2], words[3], words[13]) = (2, 2, 1, 1);
        assert_eq!(console(&words).Filter, D3D12_FILTER_MIN_MAG_MIP_POINT);
        words[13] = 4;
        assert_eq!((console(&words).Filter, console(&words).MaxAnisotropy), (D3D12_FILTER_ANISOTROPIC, 4));
        (words[1], words[2], words[13]) = (3, 3, 1);
        assert_eq!(console(&words).Filter, D3D12_FILTER_ANISOTROPIC);
    }
}
