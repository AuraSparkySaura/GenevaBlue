//! Translated shaders kept on disk (decision 0003): under the configured
//! cache folder, keyed by the container's content, by the translator
//! that translated it (the BLAKE3 of its sources and settings, [`build`]),
//! and by the rules by hash that apply to the container's program
//! (`larp_shader::emit::rules_for`), so a changed translator never serves
//! an old translation, one that did not change keeps its translations
//! through a rebuild, and a rule by hash edited, added or removed translates
//! again only the programs it applies to. Entries go through
//! `larp-pipeline`'s content-addressed cache, which writes them
//! atomically; an entry that does not read back is translated again.
//!
//! geneva (26 Dec 2026), `sound_list = <file>`: a program the file names is translated with sound numbers
//! (`larp_shader::emit::with_sound_numbers`) in each form made here (whole, quad mask variant, the vertices' part
//! of a mesh program: [`is_mesh`]), and each form of it has an entry of its own, beside the one it always had ([`sound`]).
//! An unlisted program's entries are the ones it had before the list, so switching the list on, off or to
//! another never serves the wrong form of a program.
//!
//! The entry is our own encoding of [`HostShader`]: a field added to it
//! must be added to `encode` and `decode` too (entries of older builds
//! are ignored anyway).

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use larp_pipeline::{Cache, Converter};
use larp_shader::emit::{HostShader, StaticSampler, UserData};
use larp_shader::resource::RootIndexedView;
use larp_shader::{HwStage, RootType};

static CACHE: OnceLock<Cache> = OnceLock::new();
static HITS: AtomicU64 = AtomicU64::new(0);
static MISSES: AtomicU64 = AtomicU64::new(0);

/// Keeps translated shaders in `dir` from now on.
pub fn use_shader_cache(dir: PathBuf) {
    // (Read, and said, here at the start: not at the first translation.)
    let _ = sound_list();
    match Cache::open(dir) {
        Ok(cache) => {
            let _ = CACHE.set(cache);
        }
        Err(e) => tracing::warn!(error = %e, "shader cache: cannot be opened, every shader is translated afresh"),
    }
}

/// Shaders found in the cache and translated since the start.
pub(crate) fn counts() -> (u64, u64) {
    (HITS.load(Ordering::Relaxed), MISSES.load(Ordering::Relaxed))
}

/// The programs `sound_list = <file>` names, read once ([`sound_list`]).
static SOUND: OnceLock<HashSet<u64>> = OnceLock::new();

/// geneva (26 Dec 2026): the programs `sound_list = <file>` names, which are translated with sound numbers: the
/// same program in cheaper arithmetic, exact where every number it handles is finite. The file has one program
/// a line, as the 16 hex digits of the hash the translator knows its container by ([`program_hash`]), and `#`
/// starts a comment. Read once, when the cache is opened, and its size said. Empty (and nothing said) when the
/// setting is not there; empty, with a warning, when the file cannot be read.
fn sound_list() -> &'static HashSet<u64> {
    SOUND.get_or_init(|| {
        let Some(file) = larp_core::config::active().sound_list.clone() else { return HashSet::new() };
        let text = match std::fs::read_to_string(&file) {
            Ok(text) => text,
            Err(e) => {
                tracing::warn!(error = %e, file = %file.display(), "sound_list: the file cannot be read, every program is translated as before");
                return HashSet::new();
            }
        };
        let (listed, bad) = parse_sound_list(&text);
        if !bad.is_empty() {
            let first: Vec<usize> = bad.iter().copied().take(5).collect();
            tracing::warn!(count = bad.len(), first = ?first, file = %file.display(), "sound_list: lines that are no program hash (16 hex digits), left out");
        }
        tracing::info!(programs = listed.len(), file = %file.display(), "shader cache: programs translated with sound numbers (sound_list)");
        listed
    })
}

/// The programs `text` names, and the numbers (from 1) of its lines that name none. A line is 16 hex digits and
/// nothing else, apart from a `#` comment and the spaces around; a program named twice counts once.
fn parse_sound_list(text: &str) -> (HashSet<u64>, Vec<usize>) {
    let mut listed = HashSet::new();
    let mut bad = Vec::new();
    // (A file saved with a byte order mark begins with it.)
    for (n, line) in text.strip_prefix('\u{feff}').unwrap_or(text).lines().enumerate() {
        let line = line.split('#').next().unwrap_or_default().trim();
        if line.is_empty() {
            continue;
        }
        match u64::from_str_radix(line, 16) {
            Ok(hash) if line.len() == 16 && line.bytes().all(|b| b.is_ascii_hexdigit()) => {
                listed.insert(hash);
            }
            _ => bad.push(n + 1),
        }
    }
    (listed, bad)
}

/// The hash the translator knows a container by (`larp_shader`'s `by_hash::hash`): the first 8 bytes of the
/// BLAKE3 of the container's own bytes (as far as its header's size says, not what follows), big-endian: the
/// 16 digits the layer prints for a program. `None` for what is no container.
fn program_hash(container: &[u8]) -> Option<u64> {
    let c = larp_shader::Container::parse(container).ok()?;
    let h = blake3::hash(c.raw);
    Some(u64::from_be_bytes(h.as_bytes()[..8].try_into().ok()?))
}

/// The hash (16 digits) of the program `container` holds, if its translations are made with sound numbers: it is
/// listed, and neither a replacement of ours nor a second version of it stands for it. Those win over the list: a
/// replacement is made from the ordinary translation (its bindings, and for some its very code), and a second
/// version beside the first must be made of the same numbers as it.
fn sound(container: &[u8]) -> Option<String> {
    let list = sound_list();
    if list.is_empty() {
        return None;
    }
    let hash = program_hash(container).filter(|h| list.contains(h))?;
    let name = format!("{hash:016x}");
    if crate::shader_replace::replaces(&name) || crate::pipeline::has_second_version(&name) {
        tracing::debug!(hash = %name, "sound numbers: not for this program, a replacement of ours or a second version of it stands");
        return None;
    }
    Some(name)
}

/// What identifies this translator: the BLAKE3 of its sources
/// (`larp_shader::sources`: the rules by hash are not among them, each
/// program's key takes its own, [`cached`]), of this file (the entries' encoding), and
/// of the translation settings it runs with (the loop limit, the view heap's null slot and the
/// end of the title's slots there, the clean-up passes, and every
/// `LARP_` switch a translation reads, `larp_shader::SWITCHES`).
fn build() -> &'static [u8; 32] {
    static BUILD: OnceLock<[u8; 32]> = OnceLock::new();
    BUILD.get_or_init(|| {
        let limit = larp_shader::emit::loop_limit();
        if limit != larp_shader::emit::DEFAULT_LOOP_LIMIT {
            tracing::info!(
                limit,
                "shader_loop_limit: translated loops stop sooner"
            );
        }
        let mut hash = blake3::Hasher::new();
        for source in larp_shader::sources().iter().copied().chain([include_str!("shader_cache.rs")]) {
            hash.update(&(source.len() as u64).to_le_bytes());
            hash.update(source.as_bytes());
        }
        // (Not of the package's version: a new one with the same translator keeps what is translated. 1 Jan 2027.)
        hash.update(&limit.to_le_bytes());
        // So are the view heap's null slot (it differs by host GPU) and the
        // null slot that ends the title's slots there (it follows from the
        // host's own regions, `descriptor/host.rs`): a translation cached
        // with another clamp must not be served.
        crate::descriptor::host::probe_view_limit();
        hash.update(&larp_shader::emit::view_heap_limit().to_le_bytes());
        hash.update(&larp_shader::emit::view_title_limit().to_le_bytes());
        // And whether the host runs waves of 32 (wave64 programs are made
        // for them then): known once the host is made, as it is now.
        hash.update(&[u8::from(larp_shader::emit::host_uses_wave32())]);
        // geneva (Intel port): and what the host lacks that the translator works around.
        hash.update(&[
            u8::from(larp_shader::emit::host_barycentrics()),
            u8::from(larp_shader::emit::host_atomic64_typed()),
            u8::from(larp_shader::emit::host_helper_lanes()),
            u8::from(larp_shader::emit::host_bounds()),
            u8::from(larp_shader::emit::host_in_step()),
        ]);
        // So are the switches a translation reads: without them here a
        // run with a translator switch set is served the translations an
        // earlier run of the same executable cached with the switch unset.
        for name in larp_shader::SWITCHES {
            hash.update(name.as_bytes());
            hash.update(b"=");
            let p = larp_core::config::active();
            let flag = |v: Option<bool>| v.map(|on| if on { "1" } else { "0" });
            let value = match *name {
                "f16_exact" => flag(p.f16_exact),
                "loop_report" => flag(p.loop_report),
                "mesh_edge_flags" => flag(p.mesh_edge_flags),
                "shader_loop_limit" => p.shader_loop_limit.as_deref(),
                "shader_opt" => p.shader_opt.as_deref(),
                _ => unreachable!("unregistered shader switch"),
            };
            if let Some(value) = value {
                hash.update(value.as_bytes());
            }
            hash.update(&[0]);
        }
        // And which clean-up passes ran over the translated code.
        hash.update(&larp_shader::emit::shader_opt().to_le_bytes());
        *hash.finalize().as_bytes()
    })
}

/// The translation of a console shader container, from the cache when
/// there is one.
pub(crate) fn host_shader(container: &[u8]) -> Result<HostShader, String> {
    let translate = |c: &[u8]| larp_shader::emit::translate(c).map_err(|e| e.to_string());
    translation(container, "shader.dxil", "shader-sound1.dxil", translate)
}

/// The quad mask variant of a pixel program's translation
/// (`larp_shader::emit::translate_quad_masked`), from the cache when there
/// is one: an entry of its own, beside the program's translation.
pub(crate) fn host_shader_quad_masked(container: &[u8]) -> Result<HostShader, String> {
    let translate = |c: &[u8]| larp_shader::emit::translate_quad_masked(c).map_err(|e| e.to_string());
    translation(container, "shader-quad-mask.dxil", "shader-quad-mask-sound1.dxil", translate)
}

/// A part of a mesh program's translation (`larp_shader::emit::MeshPart`), from the cache when there is
/// one: an entry of its own, beside the program's translation.
pub(crate) fn host_shader_part(container: &[u8], part: larp_shader::emit::MeshPart) -> Result<HostShader, String> {
    use larp_shader::emit::MeshPart;
    let translate = |c: &[u8]| larp_shader::emit::translate_mesh_part(c, part).map_err(|e| e.to_string());
    match part {
        MeshPart::Vertices => translation(container, "shader-vertices.dxil", "shader-vertices-sound1.dxil", translate),
        MeshPart::Triangles => stored(container, "shader-triangles.dxil", translate),
    }
}

/// A mesh program. Of a listed one only the vertices' part is made with sound numbers: that part was held against
/// the one before bit by bit (the same triangles under both, 26 December). Its triangles' part and its whole form
/// say from run to run other things on made-up data, so nothing could be shown of them.
fn is_mesh(container: &[u8]) -> bool {
    use larp_shader::{Container, FourCC, HwStage};
    Container::parse(container)
        .ok()
        .and_then(|c| c.part(FourCC::DXIL).and_then(|part| larp_shader::native_programs(part.data).ok()))
        .is_some_and(|programs| programs.iter().any(|p| matches!(p.stage, HwStage::Ms)))
}

/// The translation of `container` in the form `translate` makes (`id`: its entry), or for a listed program
/// ([`sound`]) with sound numbers, in the entry `sound_id` of its own. A form whose sound translation fails, or
/// would bind anything else than the ordinary one (`HostShader::binds_as`, and whether it reads textures, which
/// the lists' barriers go by), is kept in that entry as the ordinary translation, so that it is not tried again,
/// and said once, when it is made.
fn translation(
    container: &[u8],
    id: &'static str,
    sound_id: &'static str,
    translate: impl Fn(&[u8]) -> Result<HostShader, String> + Send + Sync,
) -> Result<HostShader, String> {
    let Some(name) = sound(container) else { return stored(container, id, translate) };
    if id == "shader.dxil" && is_mesh(container) {
        return stored(container, id, translate);
    }
    let with_sound = |c: &[u8]| -> Result<HostShader, String> {
        // (From its own entry when it has one: nothing is lost by listing a program.)
        let ordinary = stored(c, id, &translate)?;
        match larp_shader::emit::with_sound_numbers(|| translate(c)) {
            Ok(made) if made.binds_as(&ordinary) && made.textures == ordinary.textures => {
                tracing::debug!(hash = %name, form = id, ordinary = ordinary.dxil.len(), sound = made.dxil.len(), "sound numbers: translated, code bytes");
                Ok(made)
            }
            Ok(_) => {
                tracing::warn!(hash = %name, form = id, "sound numbers: the translation would bind other things, the ordinary one is kept");
                Ok(ordinary)
            }
            Err(e) => {
                tracing::warn!(hash = %name, form = id, error = %e, "sound numbers: it does not translate so, the ordinary translation is kept");
                Ok(ordinary)
            }
        }
    };
    stored(container, sound_id, with_sound)
}

/// How a second version of a compute program is made (`forms_list`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Second {
    /// In host waves of 16 lanes.
    Narrow,
    /// The same, its reads left where the console's program has them (`emit::EARLY_READS` left out).
    NarrowLate,
    /// The same, and without the shorter forms (`emit::SHORT_FORMS`): for a program the driver's compiler then gets wrong.
    NarrowPlain,
    /// As `NarrowLate`, its view tables read through the older lists (`emit::LIST_PAIRS` left out): for a program whose
    /// first version is a replacement written for those.
    NarrowTables,
    /// In host waves of 16 lanes, the numbers the program is given taken for sound ones.
    NarrowSound,
    /// As wide as the first, with sound numbers.
    WideSound,
}

/// geneva (27 Dec 2026): a second version of a compute program's translation (`forms_list`, `crate::pipeline`'s twins),
/// from the cache when there is one, in an entry of its own. An error where it would bind anything else than the
/// program's ordinary translation: the two are bound in turn.
pub(crate) fn host_shader_second(container: &[u8], how: Second) -> Result<HostShader, String> {
    use larp_shader::emit;
    let (id, narrow, sound, without) = match how {
        Second::Narrow => ("shader-narrow.dxil", true, false, 0),
        Second::NarrowLate => ("shader-narrow-late.dxil", true, false, emit::EARLY_READS),
        Second::NarrowPlain => ("shader-narrow-plain.dxil", true, false, emit::EARLY_READS | emit::SHORT_FORMS),
        Second::NarrowTables => ("shader-narrow-tables.dxil", true, false, emit::EARLY_READS | emit::LIST_PAIRS),
        Second::NarrowSound => ("shader-narrow-sound1.dxil", true, true, 0),
        Second::WideSound => ("shader-wide-sound1.dxil", false, true, 0),
    };
    let ordinary = |c: &[u8]| emit::translate(c).map_err(|e| e.to_string());
    let second = |c: &[u8]| {
        // (What the first binds: the replacement's lists are the host's to put in place, `shader_replace::old_lists`.)
        let first = match without & emit::LIST_PAIRS {
            0 => stored(c, "shader.dxil", ordinary)?,
            lists => emit::without_steps(lists, || ordinary(c))?,
        };
        let whole = || if narrow { emit::with_small_waves(16, || emit::translate(c)) } else { emit::translate(c) };
        let made = emit::without_steps(without, || if sound { emit::with_sound_numbers(whole) } else { whole() });
        let made = made.map_err(|e| e.to_string())?;
        if made.binds_as(&first) && made.textures == first.textures {
            Ok(made)
        } else {
            Err("it would bind other things than the first".into())
        }
    };
    let rules = if narrow { emit::rules_for_small_waves(container) } else { emit::rules_for(container) };
    stored_by(container, id, &rules, second)
}

/// `translate`'s translation of `container` as the entry `id` of the cache has it (made and kept if it lacks it).
fn stored(
    container: &[u8],
    id: &'static str,
    translate: impl Fn(&[u8]) -> Result<HostShader, String> + Send + Sync,
) -> Result<HostShader, String> {
    stored_by(container, id, &larp_shader::emit::rules_for(container), translate)
}

/// [`stored`], keyed on `rules`.
fn stored_by(
    container: &[u8],
    id: &'static str,
    rules: &[u8; 32],
    translate: impl Fn(&[u8]) -> Result<HostShader, String> + Send + Sync,
) -> Result<HostShader, String> {
    match CACHE.get() {
        Some(cache) => cached(
            cache,
            id,
            build(),
            larp_shader::emit::host_uses_wave32(),
            larp_shader::emit::differs_by_diagnostics(container),
            rules,
            container,
            translate,
        ),
        None => translate(container),
    }
}

/// The cache entry's converter: the build, host wave mode, diagnostics mark,
/// rules and container in ([`KEYED`] bytes before the container), the encoded
/// translation out. `ran` tells a miss from a hit.
struct Translate<F> {
    /// The converter's name: the translation or its quad mask variant.
    id: &'static str,
    translate: F,
    ran: AtomicBool,
}

impl<F: Fn(&[u8]) -> Result<HostShader, String> + Send + Sync> Converter for Translate<F> {
    fn id(&self) -> &'static str {
        self.id
    }
    fn version(&self) -> u32 {
        // Version 1 did not distinguish translations made for 32-lane hosts.
        2
    }
    fn convert(&self, input: &[u8]) -> anyhow::Result<Vec<u8>> {
        self.ran.store(true, Ordering::Relaxed);
        let shader = (self.translate)(&input[KEYED..]).map_err(anyhow::Error::msg)?;
        let _zone = larp_tracy::zone!("shader cache: encode");
        Ok(encode(&shader))
    }
}

/// The key's bytes before the container: the build, the host wave mode, the
/// diagnostics mark and the rules.
const KEYED: usize = 32 + 1 + 1 + 32;

/// `diagnostics`: whether this build's translation of the container is one a
/// build without the diagnostics feature does not make
/// (`larp_shader::emit::differs_by_diagnostics`). Only those entries are
/// kept apart: every other translation is the same in both builds, which
/// share them. `rules`: the digest of the rules by hash that apply to the
/// container's program (`larp_shader::emit::rules_for`).
fn cached(
    cache: &Cache,
    id: &'static str,
    build: &[u8; 32],
    wave32: bool,
    diagnostics: bool,
    rules: &[u8; 32],
    container: &[u8],
    translate: impl Fn(&[u8]) -> Result<HostShader, String> + Send + Sync,
) -> Result<HostShader, String> {
    let input = [&build[..], &[u8::from(wave32)], &[u8::from(diagnostics)], &rules[..], container].concat();
    debug_assert_eq!(input.len(), KEYED + container.len());
    let converter = Translate {
        id,
        translate,
        ran: AtomicBool::new(false),
    };
    for _ in 0..2 {
        let path = cache
            .get_or_convert(&converter, &input)
            .map_err(|e| format!("{e:#}"))?;
        let read = {
            let _zone = larp_tracy::zone!("shader cache: read");
            std::fs::read(&path).ok().and_then(|b| decode(&b))
        };
        if let Some(shader) = read {
            let (counter, what) = if converter.ran.load(Ordering::Relaxed) {
                (&MISSES, "translated and cached")
            } else {
                (&HITS, "from the cache")
            };
            counter.fetch_add(1, Ordering::Relaxed);
            tracing::trace!(path = %path.display(), "shader cache: {what}");
            return Ok(shader);
        }
        tracing::debug!(path = %path.display(), "shader cache: entry unreadable, translated again");
        let _ = std::fs::remove_file(&path);
    }
    MISSES.fetch_add(1, Ordering::Relaxed);
    (converter.translate)(container)
}

const MAGIC: &[u8; 4] = b"VSH1";
const STAGES: [HwStage; 8] = [
    HwStage::Ls,
    HwStage::Hs,
    HwStage::Es,
    HwStage::Gs,
    HwStage::Vs,
    HwStage::Ps,
    HwStage::Ms,
    HwStage::Cs,
];

fn root_code(r: RootType) -> u32 {
    match r {
        RootType::Constants => 0,
        RootType::Descriptor => 1,
        RootType::Table => 2,
        RootType::ImmediateSampler => 3,
        RootType::ResourceHeap => 4,
        RootType::SamplerHeap => 5,
        RootType::Other(x) => 6 + x,
    }
}

fn root_type(code: u32) -> RootType {
    match code {
        0 => RootType::Constants,
        1 => RootType::Descriptor,
        2 => RootType::Table,
        3 => RootType::ImmediateSampler,
        4 => RootType::ResourceHeap,
        5 => RootType::SamplerHeap,
        x => RootType::Other(x - 6),
    }
}

/// Little-endian words and length-prefixed lists.
fn encode(s: &HostShader) -> Vec<u8> {
    let mut out = MAGIC.to_vec();
    let word = |out: &mut Vec<u8>, v: u32| out.extend(v.to_le_bytes());
    let stage = STAGES.iter().position(|&x| x == s.stage).unwrap_or(0) as u32;
    word(&mut out, stage);
    word(&mut out, s.dxil.len() as u32);
    out.extend(&s.dxil);
    word(&mut out, s.user_data.len() as u32);
    for u in &s.user_data {
        for v in [u.index, u32::from(u.slot), root_code(u.root), u.dword] {
            word(&mut out, v);
        }
    }
    word(&mut out, s.samplers.len() as u32);
    for sampler in &s.samplers {
        for &v in sampler {
            word(&mut out, v);
        }
    }
    word(&mut out, s.static_samplers.len() as u32);
    for t in &s.static_samplers {
        let [u, v, w] = t.address;
        let words = [
            t.filter,
            u,
            v,
            w,
            t.mip_lod_bias.to_bits(),
            t.max_anisotropy,
            t.comparison,
            t.border,
            t.min_lod.to_bits(),
            t.max_lod.to_bits(),
        ];
        for v in words {
            word(&mut out, v);
        }
    }
    for slots in [&s.root_cbvs, &s.root_srvs, &s.root_uavs] {
        word(&mut out, slots.len() as u32);
        out.extend(slots);
    }
    word(&mut out, s.root_indexed_views.len() as u32);
    for view in &s.root_indexed_views {
        for value in [
            u32::from(view.table_slot),
            u32::from(view.constant_slot),
            view.constant_dword,
            view.byte_offset,
            u32::from(view.shift),
        ] {
            word(&mut out, value);
        }
    }
    word(&mut out, s.half_views.len() as u32);
    for &(slot, dword) in &s.half_views {
        word(&mut out, u32::from(slot));
        word(&mut out, dword);
    }
    word(&mut out, s.half_accesses);
    for n in s.lds_meetings {
        word(&mut out, n);
    }
    word(&mut out, s.constant_reads.len() as u32);
    for &(slot, dword, end, computed) in &s.constant_reads {
        for value in [u32::from(slot), dword, end, computed] {
            word(&mut out, value);
        }
    }
    word(&mut out, s.slot_views.len() as u32);
    for &(slot, entry) in &s.slot_views {
        word(&mut out, u32::from(slot));
        word(&mut out, entry);
    }
    word(&mut out, u32::from(s.textures));
    out
}

fn decode(bytes: &[u8]) -> Option<HostShader> {
    struct Reader<'a>(&'a [u8]);
    impl<'a> Reader<'a> {
        fn take(&mut self, n: usize) -> Option<&'a [u8]> {
            let (head, rest) = self.0.split_at_checked(n)?;
            self.0 = rest;
            Some(head)
        }
        fn word(&mut self) -> Option<u32> {
            Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
        }
        fn list(&mut self) -> Option<Vec<u8>> {
            let n = self.word()? as usize;
            Some(self.take(n)?.to_vec())
        }
    }
    let mut r = Reader(bytes);
    if r.take(4)? != MAGIC {
        return None;
    }
    let stage = *STAGES.get(r.word()? as usize)?;
    let dxil = r.list()?;
    let n = r.word()? as usize;
    let mut user_data = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        user_data.push(UserData {
            index: r.word()?,
            slot: u8::try_from(r.word()?).ok()?,
            root: root_type(r.word()?),
            dword: r.word()?,
        });
    }
    let n = r.word()? as usize;
    let mut samplers = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        samplers.push([r.word()?, r.word()?, r.word()?, r.word()?]);
    }
    let n = r.word()? as usize;
    let mut static_samplers = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        static_samplers.push(StaticSampler {
            filter: r.word()?,
            address: [r.word()?, r.word()?, r.word()?],
            mip_lod_bias: f32::from_bits(r.word()?),
            max_anisotropy: r.word()?,
            comparison: r.word()?,
            border: r.word()?,
            min_lod: f32::from_bits(r.word()?),
            max_lod: f32::from_bits(r.word()?),
        });
    }
    let root_cbvs = r.list()?;
    let root_srvs = r.list()?;
    let root_uavs = r.list()?;
    let n = r.word()? as usize;
    let mut root_indexed_views = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        root_indexed_views.push(RootIndexedView {
            table_slot: u8::try_from(r.word()?).ok()?,
            constant_slot: u8::try_from(r.word()?).ok()?,
            constant_dword: r.word()?,
            byte_offset: r.word()?,
            shift: u8::try_from(r.word()?).ok().filter(|&s| s < 32)?,
        });
    }
    let n = r.word()? as usize;
    let mut half_views = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        half_views.push((u8::try_from(r.word()?).ok()?, r.word()?));
    }
    let half_accesses = r.word()?;
    let lds_meetings = [r.word()?, r.word()?];
    let n = r.word()? as usize;
    let mut constant_reads = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        constant_reads.push((u8::try_from(r.word()?).ok()?, r.word()?, r.word()?, r.word()?));
    }
    let n = r.word()? as usize;
    let mut slot_views = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        slot_views.push((u8::try_from(r.word()?).ok()?, r.word()?));
    }
    let textures = r.word()? != 0;
    r.0.is_empty().then_some(HostShader {
        stage,
        dxil,
        user_data,
        samplers,
        static_samplers,
        root_cbvs,
        root_srvs,
        root_uavs,
        root_indexed_views,
        half_views,
        half_accesses,
        lds_meetings,
        constant_reads,
        slot_views,
        textures,
    })
}

#[test]
fn the_sound_list_has_a_program_hash_a_line() {
    let text = "0a2ea81ca59d6510\n# a comment\n\n  25EBC92075B62822  # upper case, spaces, a comment\r\n0000000000000001\nffffffffffffffff\n0a2ea81ca59d6510";
    let (listed, bad) = parse_sound_list(text);
    assert_eq!(bad, Vec::<usize>::new());
    // (the same hash twice counts once, and a leading zero is a digit)
    let want: HashSet<u64> = [0x0a2e_a81c_a59d_6510, 0x25eb_c920_75b6_2822, 1, u64::MAX].into();
    assert_eq!(listed, want);
    assert_eq!(parse_sound_list(""), (HashSet::new(), vec![]));
    assert_eq!(parse_sound_list("# nothing\n\n   \n"), (HashSet::new(), vec![]));
}

#[test]
fn a_line_that_is_no_program_hash_is_left_out_and_numbered() {
    let text = [
        "0a2ea81ca59d651",
        "0a2ea81ca59d65100",
        "0a2ea81ca59d651g",
        "+a2ea81ca59d6510",
        "0x2ea81ca59d6510",
        "0a2ea81ca59d6510 25ebc92075b62822",
        "[vertex 0a2ea81ca59d6510, pixel 25ebc92075b62822]",
        "25ebc92075b62822",
        "# 0a2ea81ca59d6510 is a comment",
        "-1",
    ]
    .join("\n");
    let (listed, bad) = parse_sound_list(&text);
    assert_eq!(bad, vec![1, 2, 3, 4, 5, 6, 7, 10]);
    assert_eq!(listed, HashSet::from([0x25eb_c920_75b6_2822]));
}

#[test]
fn a_file_with_a_byte_order_mark_is_read_whole() {
    let (listed, bad) = parse_sound_list("\u{feff}0a2ea81ca59d6510\n25ebc92075b62822\n");
    assert!(bad.is_empty());
    assert_eq!(listed.len(), 2);
}

#[test]
fn a_container_is_known_by_the_hash_of_its_own_bytes() {
    // The smallest container: the header, no parts, its size in it.
    let mut empty = vec![0u8; 32];
    empty[..4].copy_from_slice(b"DXBC");
    empty[0x18..0x1C].copy_from_slice(&32u32.to_le_bytes());
    let h = blake3::hash(&empty);
    let expected = u64::from_be_bytes(h.as_bytes()[..8].try_into().unwrap());
    assert_eq!(program_hash(&empty), Some(expected));
    // As the layer prints a program's hash.
    assert_eq!(format!("{expected:016x}"), h.to_hex()[..16]);
    // What follows the container is not part of it.
    let mut more = empty.clone();
    more.extend_from_slice(b"tail");
    assert_eq!(program_hash(&more), Some(expected));
    assert_eq!(program_hash(b"not a container"), None);
}
