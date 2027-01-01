//! Pipeline states. Both descriptions start as on PC: the root signature,
//! then the shader stages (five for graphics, one for compute); streams
//! carry the rest of the graphics state as subobjects of the standard
//! types.
//!
//! Host pipelines are made on a pipeline's first draw, not at creation:
//! The title creates some 60,000 pipelines in its first 20
//! seconds and draws with a few dozen (decision 0007, step 3). Shader
//! containers are shared by content hash and translated once, on first
//! use (decision 0003).
//!
//! shortcut: only vertex plus pixel pipelines from streams and compute
//! pipelines get host pipelines; mesh, tessellation and geometry stages,
//! and the plain graphics description, keep their containers only. The 32-byte
//! packet after the header stays zero: titles only copy it inline, which
//! our null command-list limits keep from running.
#![allow(clippy::not_unsafe_ptr_arg_deref)]

use std::collections::HashMap;
use std::mem::offset_of;
use std::sync::{Arc, Mutex, OnceLock};

use crate::object::{self, E_INVALIDARG, HRESULT, Iid, Object, PIPELINE, Table, This, guid};
use crate::resource::PAGEABLE_IIDS;

const PIPELINE_IIDS: [Iid; 4] = [
    guid(
        0x765a30f3,
        0xf624,
        0x4c6f,
        [0xa8, 0x28, 0xac, 0xe9, 0x48, 0x62, 0x24, 0x45],
    ),
    PAGEABLE_IIDS[0],
    PAGEABLE_IIDS[1],
    PAGEABLE_IIDS[2],
];

#[repr(C)]
pub(crate) struct Bytecode {
    code: *const u8,
    size: usize,
}

#[repr(C)]
pub(crate) struct GraphicsHead {
    root: This,
    /// Vertex, pixel, domain, hull, geometry.
    stages: [Bytecode; 5],
}

#[repr(C)]
pub(crate) struct ComputeHead {
    root: This,
    stage: Bytecode,
}

/// A shader container a title passed, shared by every pipeline with the
/// same bytes.
pub(crate) struct Shader {
    pub(crate) stage: &'static str,
    /// The first 8 bytes of its BLAKE3, as logged.
    pub(crate) hash: String,
    container: Arc<Vec<u8>>,
    translated: OnceLock<Option<Translated>>,
    /// A pixel program's quad mask variant ([`Shader::quad_translated`]).
    quad: OnceLock<Option<Translated>>,
    /// A mesh program's vertices and triangles ([`Shader::parts`]).
    parts: OnceLock<Option<[Arc<Shader>; 2]>>,
    /// Which of those this one is.
    part: Option<larp_shader::emit::MeshPart>,
}

impl std::fmt::Debug for Shader {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} {}", self.stage, self.hash)
    }
}

/// Every container seen, by full content hash.
static SHADERS: Mutex<Option<HashMap<[u8; 32], Arc<Shader>>>> = Mutex::new(None);

/// For the memory lines: containers kept and their bytes, translations
/// kept and the bytes of their host code. None of them is ever let go
/// (geneva: but the host code, [`let_codes_go`]).
static KEPT: [std::sync::atomic::AtomicU64; 4] = [const { std::sync::atomic::AtomicU64::new(0) }; 4];

/// What the shader table keeps in memory: containers and their bytes,
/// translations and their bytes.
#[cfg_attr(not(feature = "diagnostics"), allow(dead_code))]
pub(crate) fn kept() -> [u64; 4] {
    use std::sync::atomic::Ordering::Relaxed;
    [
        KEPT[0].load(Relaxed),
        KEPT[1].load(Relaxed),
        KEPT[2].load(Relaxed),
        KEPT[3].load(Relaxed),
    ]
}

/// The shared container for `bytes`.
fn shader(stage: &'static str, bytes: &[u8]) -> Arc<Shader> {
    let full = blake3::hash(bytes);
    let mut shaders = SHADERS.lock().unwrap_or_else(|e| e.into_inner());
    shaders
        .get_or_insert_with(HashMap::new)
        .entry(*full.as_bytes())
        .or_insert_with(|| {
            KEPT[0].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            KEPT[1].fetch_add(bytes.len() as u64, std::sync::atomic::Ordering::Relaxed);
            Arc::new(Shader {
                stage,
                hash: full.to_hex()[..16].to_owned(),
                container: Arc::new(bytes.to_vec()),
                translated: OnceLock::new(),
                quad: OnceLock::new(),
                parts: OnceLock::new(),
                part: None,
            })
        })
        .clone()
}

/// geneva (23 Dec 2026): a translation's host code, apart from what draws read of it, so that it can be
/// let go once the pipelines are made ([`let_codes_go`]) and read from the shader cache again for one
/// made later ([`Shader::code`]).
#[derive(Default)]
pub(crate) struct Code {
    held: Mutex<Option<Arc<Vec<u8>>>>,
    /// The code's hash where it is as the shader cache has it: such code can be let go. `None` for a
    /// replacement's, for steps put in another order and for a stage of ours.
    cached: Option<blake3::Hash>,
}

/// Lets the code of every translation go that the shader cache has, once more than [`CODE_ROOM`] is
/// held (`code_let_go=1`; off when not set): called when the workers have made what was queued.
/// A run's start reads the translations of the title's 19,000 programs to name their pipelines; their
/// code, 800 MB, stayed in memory for the whole run and nothing read it.
pub(crate) fn let_codes_go() {
    use std::sync::atomic::Ordering::Relaxed;
    if KEPT[3].load(Relaxed) < CODE_ROOM || !larp_core::config::active().code_let_go.unwrap_or(false) {
        return;
    }
    let mut gone = [0u64; 2];
    if let Some(shaders) = SHADERS.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        let parts = |s: &'_ Arc<Shader>| s.parts.get().and_then(|p| p.clone()).into_iter().flatten();
        let all: Vec<Arc<Shader>> = shaders.values().flat_map(|s| parts(s).chain([s.clone()])).collect();
        for t in all.iter().flat_map(|s| [&s.translated, &s.quad]).filter_map(|t| t.get()?.as_ref()) {
            if t.code.cached.is_some()
                && let Some(code) = t.code.held.lock().unwrap_or_else(|e| e.into_inner()).take()
            {
                gone[0] += 1;
                gone[1] += code.len() as u64;
            }
        }
    }
    KEPT[3].fetch_sub(gone[1], Relaxed);
    if gone[0] > 0 {
        static SAID: std::sync::Once = std::sync::Once::new();
        SAID.call_once(|| {
            tracing::info!(
                translations = gone[0],
                mb = gone[1] >> 20,
                "shaders: the translations' code is let go, read again for a pipeline made later (code_let_go=1)"
            );
        });
    }
}

/// The code held before it is let go, in bytes.
const CODE_ROOM: u64 = 32 << 20;

/// A translated shader and the console resources its code reads.
pub(crate) struct Translated {
    /// (Its `dxil` is empty: [`Translated::code`] has it.)
    pub(crate) host: larp_shader::emit::HostShader,
    code: Code,
    pub(crate) used: Vec<larp_shader::UsedResource>,
    /// Whether the shader's code can store to buffer memory ([`stores`]);
    /// true when its code is not known.
    pub(crate) stores: bool,
    /// Whether it can store through raw addresses ([`stores_by_address`]);
    /// true when its code is not known.
    pub(crate) stores_by_address: bool,
    /// Whether it can store to textures through unordered access
    /// ([`stores_images`]); true when its code is not known.
    pub(crate) stores_images: bool,
    /// A compute program's thread-group size on the console (`numthreads`;
    /// a host group runs one console group, whatever its own size).
    pub(crate) threads: Option<[u32; 3]>,
    /// Its code is a replacement's (`crate::shader_replace`), not the translation's.
    pub(crate) replaced: bool,
    /// Whether the console program is given the place of the whole view heap (SM 6.6 dynamic
    /// resources): it may take any view by an index.
    pub(crate) heap: bool,
    /// Whether its code has a store or an atomic through a buffer view ([`stores_views`]).
    pub(crate) stores_views: bool,
}

/// geneva (1 Jan 2027): the engine's blur takes its count of pairs (offset and weight) from constants, and for the make-up in a mirror gives
/// a view of fewer. The console reads 0 past a view's end; named by its place in the heap the view has none, so the blur's own constants
/// behind it were taken for weights and the make-up spread over the whole face. These two get a view of the title's own size.
const KEEPS_ITS_END: [&str; 2] = ["99c77b686a2d332c", "fd67a8f1ed9dbd52"];

fn keep_ends(hash: &str, slots: &mut Vec<(u8, u32)>) {
    if KEEPS_ITS_END.contains(&hash) && !slots.contains(&(0, 0)) {
        slots.push((0, 0));
    }
}

impl Translated {
    /// With its host code put apart; `cached`: the code is as the shader cache has it.
    fn sealed(mut self, cached: bool) -> Translated {
        let code = std::mem::take(&mut self.host.dxil);
        KEPT[3].fetch_add(code.len() as u64, std::sync::atomic::Ordering::Relaxed);
        self.code = Code { cached: cached.then(|| blake3::hash(&code)), held: Mutex::new(Some(Arc::new(code))) };
        self
    }

    /// Whether what runs on the card may store to title memory at an address its code computes. The
    /// translation reaches such memory through the directory at `SLOT_MEMORY` alone
    /// (`larp_shader` `Lower::memory`): without it there is nothing to store through, whatever the
    /// console code looks like (a jump at the end of a vertex program counts as code not known).
    pub(crate) fn writes_memory(&self) -> bool {
        self.stores_by_address && (self.replaced || self.host.root_srvs.contains(&larp_shader::emit::SLOT_MEMORY))
    }

    /// Whether it may store through a view it picks from the whole heap by an index: it stores to
    /// buffers and takes the heap's place (or the strides of its views), or has such a view declared.
    pub(crate) fn writes_picked(&self) -> bool {
        use larp_shader::{ResourceType, RootType};
        (self.stores_views || self.replaced && self.stores)
            && (self.host.root_srvs.contains(&larp_shader::emit::SLOT_STRIDES)
                || self.heap
                || self.used.iter().any(|u| u.kind == ResourceType::Uav && !matches!(u.root, RootType::Table | RootType::Descriptor)))
    }
}

impl Shader {
    /// The host code of its translation, or with `quad` of its quad mask variant's; read from the
    /// shader cache again if it was let go ([`let_codes_go`]).
    pub(crate) fn code(&self, quad: bool) -> Option<Arc<Vec<u8>>> {
        let t = if quad { self.quad_translated() } else { self.translated() }?;
        if let Some(code) = &*t.code.held.lock().unwrap_or_else(|e| e.into_inner()) {
            return Some(code.clone());
        }
        let form = match self.part {
            _ if quad => Form::QuadMasked,
            Some(part) => Form::Part(part),
            None => Form::Whole,
        };
        let code = match form.host(&self.container) {
            Ok(host) => host.dxil,
            Err(e) => {
                tracing::warn!(stage = self.stage, hash = %self.hash, error = %e, "shader: its code could not be read again");
                return None;
            }
        };
        if t.code.cached != Some(blake3::hash(&code)) {
            tracing::warn!(stage = self.stage, hash = %self.hash, "shader: its code read again is not what it was");
        }
        let code = Arc::new(code);
        let mut held = t.code.held.lock().unwrap_or_else(|e| e.into_inner());
        if held.is_none() {
            KEPT[3].fetch_add(code.len() as u64, std::sync::atomic::Ordering::Relaxed);
            *held = Some(code.clone());
        }
        Some(code)
    }

    /// The translation, made on first use; a shader that does not
    /// translate is logged once.
    pub(crate) fn translated(&self) -> Option<&Translated> {
        timed(
            &self.translated,
            || {
                let zone = larp_tracy::zone!("shader translation", "{} {}", self.stage, self.hash);
                let mut done = translate(&self.container, Form::Whole);
                drop(zone);
                // A program that does not translate, with a replacement whose interface is made
                // from the console layout (`shader_replace::without_translation`).
                let mut without = false;
                if let Err(e) = &done
                    && let Some(t) = untranslated(&self.container, &self.hash, self.stage)
                {
                    tracing::debug!(
                        stage = self.stage,
                        hash = %self.hash,
                        error = %e,
                        "shader: does not translate, its replacement is used without a translation"
                    );
                    done = Ok(t);
                    without = true;
                }
                // `shader_save=<dir>`: each shader as the title gave it (`.cdxil`) and as
                // translated (`.dxil`), by the hash crash reports name it with
                if let Some(dir) = larp_core::config::active().shader_save.clone().map(std::path::PathBuf::into_os_string) {
                    let dir = std::path::PathBuf::from(dir);
                    let _ = std::fs::create_dir_all(&dir);
                    let stem = format!("{}.{}", self.hash, self.stage);
                    let _ = std::fs::write(dir.join(format!("{stem}.cdxil")), &self.container[..]);
                    if let Ok(t) = &done {
                        let _ = std::fs::write(dir.join(format!("{stem}.dxil")), &t.host.dxil);
                    }
                }
                // Our own code for the program in place of the translation's, its bindings the
                // translation's (`shader_replace`); after the save, which keeps the translator's
                // output.
                let mut cached = !without;
                match &mut done {
                    Ok(t) => {
                        larp_shader::emit::read_beside(&self.hash, &t.host.slot_views, &mut t.used);
                        keep_ends(&self.hash, &mut t.host.slot_views);
                        let as_cached = t.host.dxil.as_ptr();
                        let applied = crate::shader_replace::apply(&self.hash, self.stage, &mut t.host);
                        if applied.is_none() {
                            crate::reordered::apply(&self.hash, self.stage, &mut t.host);
                        }
                        t.replaced = applied.is_some();
                        if t.replaced {
                            t.used.extend(crate::shader_replace::more_used(&self.hash, self.stage));
                        }
                        // (Put in its place while the first still stood: another address.)
                        cached &= applied.is_none() && t.host.dxil.as_ptr() == as_cached;
                        if without && applied.is_none() {
                            done = Err("it does not translate, and its replacement was refused".to_owned());
                        }
                    }
                    Err(_) => crate::shader_replace::untranslated(&self.hash, self.stage),
                }
                if let Ok(t) = &done {
                    crate::halves::translated(&self.hash, self.stage, &t.host);
                    #[cfg(feature = "diagnostics")]
                    if let [made, left] = t.host.lds_meetings
                        && made + left > 0
                    {
                        use std::sync::atomic::Ordering::Relaxed;
                        LDS_MEETINGS[0].fetch_add(1, Relaxed);
                        LDS_MEETINGS[1].fetch_add(u64::from(made), Relaxed);
                        LDS_MEETINGS[2].fetch_add(u64::from(left), Relaxed);
                        tracing::debug!(
                            hash = %self.hash,
                            made,
                            left,
                            "console waves in two host waves: LDS meetings made, and left out where no LDS write lies \
                             since they met"
                        );
                    }
                    KEPT[2].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                }
                match &done {
                    Ok(t) => tracing::trace!(
                        stage = self.stage,
                        hash = %self.hash,
                        user_data = t.host.user_data.len(),
                        samplers = t.host.samplers.len(),
                        "shader: translated"
                    ),
                    Err(e) => tracing::warn!(
                        stage = self.stage,
                        hash = %self.hash,
                        error = %e,
                        "shader: does not translate, its pipelines' draws are dropped"
                    ),
                }
                if let Some(e) = larp_shader::emit::live_quads_fell_back() {
                    tracing::debug!(
                        hash = %self.hash,
                        error = %e,
                        "killed lanes: leave at the kill in this program, which does not translate with them going on \
                         with their quad"
                    );
                }
                #[cfg(feature = "diagnostics")]
                if done.is_ok() && self.stage == "pixel" {
                    let kills = larp_shader::emit::live_quad_kills(&self.container);
                    if kills > 0 {
                        use std::sync::atomic::Ordering::Relaxed;
                        LIVE_QUADS[0].fetch_add(1, Relaxed);
                        LIVE_QUADS[1].fetch_add(kills as u64, Relaxed);
                        tracing::trace!(hash = %self.hash, kills, "killed lanes go on with their quad");
                    }
                }
                #[cfg(feature = "diagnostics")]
                if done.is_ok() {
                    use std::sync::atomic::Ordering::Relaxed;
                    for (k, n) in larp_shader::emit::lane_reads(&self.container).into_iter().enumerate() {
                        if n > 0 {
                            LANE_READS[2 * k].fetch_add(1, Relaxed);
                            LANE_READS[2 * k + 1].fetch_add(n as u64, Relaxed);
                        }
                    }
                }
                done.ok().map(|t| t.sealed(cached))
            },
        )
    }

    /// A pixel program's quad mask variant, made on first use: its translation
    /// that begins by killing the pixels the draw's quad sample mask leaves out
    /// and is depth-tested after it runs
    /// (`larp_shader::emit::translate_quad_masked`). None for other stages, for
    /// a program that does not translate, and for one whose code is a
    /// replacement's (a replacement has no variant): its draws with a quad
    /// sample mask are drawn whole. Each is said once. (geneva: where the
    /// replacement is the translation with a few lines changed, the variant is
    /// the translation's, without the change: a thing goes on fading.)
    pub(crate) fn quad_translated(&self) -> Option<&Translated> {
        timed(
            &self.quad,
            || {
                if self.stage != "pixel"
                    || self.translated()?.replaced && !crate::shader_replace::patched(&self.hash, self.stage)
                {
                    if self.stage == "pixel" {
                        tracing::warn!(
                            hash = %self.hash,
                            "quad mask variant: none for a replaced pixel program, its draws with a quad sample \
                             mask are drawn whole"
                        );
                    }
                    return None;
                }
                let zone = larp_tracy::zone!("shader translation (quad mask variant)", "{}", self.hash);
                let done = translate(&self.container, Form::QuadMasked);
                drop(zone);
                match done {
                    Ok(mut t) => {
                        larp_shader::emit::read_beside(&self.hash, &t.host.slot_views, &mut t.used);
                        keep_ends(&self.hash, &mut t.host.slot_views);
                        let first = depth_first(&self.container);
                        let stores = t.stores || t.stores_images;
                        tracing::trace!(
                            hash = %self.hash,
                            depth_tested_first_on_the_console = first,
                            stores,
                            "quad mask variant: translated"
                        );
                        #[cfg(feature = "diagnostics")]
                        crate::draw::quad_variant_translated(first, stores);
                        Some(t.sealed(true))
                    }
                    Err(e) => {
                        tracing::warn!(
                            hash = %self.hash,
                            error = %e,
                            "quad mask variant: does not translate, draws with a quad sample mask are drawn whole"
                        );
                        None
                    }
                }
            },
        )
    }

    /// geneva (23 Dec 2026): a mesh program's vertices and its triangles as a vertex and a compute program
    /// (`larp_shader::emit::MeshPart`, `crate::plain`), made on first use. None for another stage, for a mesh
    /// program of another shape and for one whose code is a replacement's.
    pub(crate) fn parts(&self) -> Option<&[Arc<Shader>; 2]> {
        use larp_shader::emit::MeshPart;
        let make = || {
            if self.stage != "mesh" || self.translated()?.replaced {
                return None;
            }
            let one = |part, stage, name| {
                let made = translate(&self.container, Form::Part(part))
                    .inspect_err(|e| tracing::debug!(hash = %self.hash, error = %e, "mesh program: it has no {name} of its own"))
                    .ok()?;
                let translated = OnceLock::new();
                let _ = translated.set(Some(made.sealed(true)));
                Some(Arc::new(Shader {
                    stage,
                    // (not a program's hash: nothing is found by it)
                    hash: format!("{}-{name}", self.hash),
                    container: self.container.clone(),
                    translated,
                    quad: OnceLock::new(),
                    parts: OnceLock::new(),
                    part: Some(part),
                }))
            };
            Some([one(MeshPart::Vertices, "vertex", "vertices")?, one(MeshPart::Triangles, "compute", "triangles")?])
        };
        self.parts.get_or_init(make).as_ref()
    }
}

/// The time taken to have a shader's translation (or its quad mask
/// variant's), in ns since the start: by the thread that made it (with the
/// cache's read and the console program's parse; a variant's includes its
/// program's translation where that was made for it), and by threads that
/// waited for another's to be made. Read by the "host pipelines: all made" line.
pub(crate) static TRANSLATION_NS: [std::sync::atomic::AtomicU64; 2] =
    [const { std::sync::atomic::AtomicU64::new(0) }; 2];

/// `cell`'s translation, made by `init` on first use, its time counted in
/// [`TRANSLATION_NS`] unless it was there already.
fn timed(cell: &OnceLock<Option<Translated>>, init: impl FnOnce() -> Option<Translated>) -> Option<&Translated> {
    if let Some(t) = cell.get() {
        return t.as_ref();
    }
    let began = std::time::Instant::now();
    let mut made_here = false;
    let t = cell.get_or_init(|| {
        made_here = true;
        init()
    });
    let ns = u64::try_from(began.elapsed().as_nanos()).unwrap_or(u64::MAX);
    TRANSLATION_NS[usize::from(!made_here)].fetch_add(ns, std::sync::atomic::Ordering::Relaxed);
    t.as_ref()
}

/// Whether the console depth-tests the pixel program of `container` before it
/// runs (its depth control's test-before-the-program bit, 12, with no depth,
/// stencil or coverage export, bits 0 to 2 and 8). For the diagnostics'
/// counts: the translation declares such a program early depth and stencil
/// to the host unless its outputs' kinds forbid it (`larp_shader`
/// `lower::early_depth`), and its quad mask variant does not.
fn depth_first(container: &[u8]) -> bool {
    use larp_shader::{Container, FourCC, HwStage, native::StageIo};
    let Some(programs) = Container::parse(container)
        .ok()
        .and_then(|c| larp_shader::native_programs(c.part(FourCC::DXIL)?.data).ok())
    else {
        return false;
    };
    programs.iter().any(|p| {
        matches!((p.stage, &p.io), (HwStage::Ps, StageIo::Ps { db_shader_control, .. })
            if db_shader_control & 1 << 12 != 0 && db_shader_control & (0b111 | 1 << 8) == 0)
    })
}

/// The pixel stage of the quad mask variant of a pipeline that has none, for
/// its first stage `first` (`larp_shader::emit::quad_mask_ps`): it reads
/// nothing of the title's and stores nothing.
pub(crate) fn quad_mask_stage(first: &Shader) -> Option<Arc<Shader>> {
    let host = match larp_shader::emit::quad_mask_ps(&first.code(false)?) {
        Ok(host) => host,
        Err(e) => {
            tracing::warn!(first = %first.hash, error = %e, "quad mask variant: no pixel stage made");
            return None;
        }
    };
    let translated = OnceLock::new();
    let made = Translated {
        host,
        code: Code::default(),
        used: Vec::new(),
        stores: false,
        stores_by_address: false,
        stores_images: false,
        threads: None,
        replaced: false,
        heap: false,
        stores_views: false,
    };
    let _ = translated.set(Some(made.sealed(false)));
    Some(Arc::new(Shader {
        stage: "pixel",
        // (not a program's hash: nothing is found by it)
        hash: format!("{}-quad-mask", first.hash),
        container: Arc::default(),
        translated,
        quad: OnceLock::new(),
        parts: OnceLock::new(),
        part: None,
    }))
}

/// For a program that does not translate, what its replacement binds when
/// the folder has one with an interface (`shader_replace::without_translation`),
/// and the console resources its code reads, as [`translate`] gives them.
fn untranslated(container: &[u8], hash: &str, stage: &str) -> Option<Translated> {
    use larp_shader::{Container, FourCC};
    let c = Container::parse(container).ok()?;
    let programs = larp_shader::native_programs(c.part(FourCC::DXIL)?.data).ok()?;
    use larp_shader::HwStage;
    let native = programs.iter().find(|p| matches!(p.stage, HwStage::Vs | HwStage::Ps | HwStage::Ms | HwStage::Cs))?;
    let host = crate::shader_replace::without_translation(hash, stage, native)?;
    Some(native_half(host, programs))
}

/// What of a program is translated.
#[derive(Clone, Copy)]
enum Form {
    Whole,
    /// Its quad mask variant (`larp_shader::emit::translate_quad_masked`).
    QuadMasked,
    /// The vertices or the triangles of a mesh program ([`Shader::parts`]).
    Part(larp_shader::emit::MeshPart),
}

impl Form {
    /// That translation of `container`, from the cache when there is one.
    fn host(self, container: &[u8]) -> Result<larp_shader::emit::HostShader, String> {
        match self {
            Form::Whole => crate::shader_cache::host_shader(container),
            Form::QuadMasked => crate::shader_cache::host_shader_quad_masked(container),
            Form::Part(part) => crate::shader_cache::host_shader_part(container, part),
        }
    }
}

/// The translation of `container` in the form `form`.
fn translate(container: &[u8], form: Form) -> Result<Translated, String> {
    use larp_shader::{Container, FourCC};
    // The translation depends on it (a view index past a capped heap).
    crate::descriptor::host::probe_view_limit();
    let c = Container::parse(container).map_err(|e| e.to_string())?;
    let programs = match c.part(FourCC::DXIL) {
        Some(part) => larp_shader::native_programs(part.data).map_err(|e| e.to_string())?,
        None => Vec::new(),
    };
    Ok(native_half(form.host(container)?, programs))
}

/// [`translate`], for the offline looks at a run's programs (`crate::cardexport`).
#[cfg(test)]
pub(crate) fn translated_of(container: &[u8]) -> Result<Translated, String> {
    translate(container, Form::Whole)
}

/// [`Translated`] of `host` and the console programs of its container.
fn native_half(host: larp_shader::emit::HostShader, programs: Vec<larp_shader::NativeProgram>) -> Translated {
    use larp_shader::HwStage;
    let stores = programs.is_empty() || programs.iter().any(stores);
    let stores_by_address = programs.is_empty() || programs.iter().any(stores_by_address);
    let stores_images = programs.is_empty() || programs.iter().any(stores_images);
    let threads = programs.iter().find_map(|p| match p.io {
        larp_shader::native::StageIo::Cs(cs) => Some(cs.threads),
        _ => None,
    });
    let stores_views = programs.is_empty() || programs.iter().any(stores_views);
    let heap = programs.is_empty() || programs.iter().any(|p| p.layout.iter().any(|x| x.root == larp_shader::RootType::ResourceHeap));
    let used = programs
        .into_iter()
        .find(|p| {
            matches!(
                p.stage,
                HwStage::Vs | HwStage::Ps | HwStage::Ms | HwStage::Cs
            )
        })
        .map(|p| p.used)
        .unwrap_or_default();
    let code = Code::default();
    Translated { host, code, used, stores, stores_by_address, stores_images, threads, replaced: false, heap, stores_views }
}

/// The console's ray-tracing structure builder (`XboxBvhBuilder.dll`; its programs are the
/// ones with a spilled user-data table) never runs: its calls are answered by host structures
/// (`crate::bvh`), so its stages are dispatched only when those calls are not hooked. Its
/// pipelines are created by the DLL as any other; none gets a host pipeline, and a dispatch of
/// one is dropped (`draw.rs`).
/// Whether `shaders` are a pipeline of the structure builder.
fn of_builder(shaders: &[Arc<Shader>]) -> bool {
    use larp_shader::{Container, FourCC};
    let [shader] = shaders else { return false };
    if shader.stage != "compute" {
        return false;
    }
    let Ok(c) = Container::parse(&shader.container) else {
        return false;
    };
    c.part(FourCC::DXIL)
        .and_then(|part| larp_shader::native_programs(part.data).ok())
        .is_some_and(|programs| programs.iter().any(larp_shader::spill::is_spilled))
}

/// geneva (Intel port): whether `shaders` are a pipeline of a program with ray queries: one of the
/// translator's site table, or one replaced by a program that declares structure views. With
/// host ray tracing left off (`crate::rt::off`) such a pipeline is neither made nor dispatched,
/// as the structure builder's ([`of_builder`]).
/// Not one whose replacement has no ray query while those run (`crate::rt::miss`, the "miss"
/// copies): it is made and dispatched as any other program.
pub(crate) fn of_queries(shaders: &[Arc<Shader>]) -> bool {
    let [shader] = shaders else { return false };
    if shader.stage != "compute" {
        return false;
    }
    // Translated without its rays (and nothing in the translation's place): a program as any other.
    if u64::from_str_radix(&shader.hash, 16).is_ok_and(larp_shader::emit::sites::without_rays)
        && !crate::shader_replace::replaces(&shader.hash)
    {
        return false;
    }
    let queries = u64::from_str_radix(&shader.hash, 16).ok().and_then(larp_shader::emit::sites::program).is_some()
        || crate::shader_replace::has_structure_views(&shader.hash);
    queries && !(crate::rt::miss() && crate::shader_replace::traces(&shader.hash) == Some(false))
}

/// Whether the title's pipeline `this` is one of the structure builder's.
pub(crate) fn is_builder(this: This) -> bool {
    !this.is_null() && pipeline(this).builder
}

/// geneva (26 Dec 2026): whether a second version of the compute program `hash` is held ready beside it
/// ([`twins`]). Such a program is not translated with sound numbers (`crate::shader_cache`, `sound_list`): the
/// two versions are bound in turn and must be made of the same numbers.
pub(crate) fn has_second_version(hash: &str) -> bool {
    twins::known(hash)
}

/// The fewest lanes a wave of the card has, for the narrow second versions ([`twins`]).
pub(crate) fn least_lanes(lanes: u32) {
    twins::LEAST_LANES.store(lanes, std::sync::atomic::Ordering::Relaxed);
}

/// Whether the card runs waves of some width from `least` to `most` lanes. True while no card is known (offline).
pub(crate) fn runs_lanes((least, most): (u32, u32)) -> bool {
    let (fewest, widest) = (twins::LEAST_LANES.load(std::sync::atomic::Ordering::Relaxed), larp_shader::emit::host_widest_wave());
    fewest == 0 || widest == 0 || (least <= widest && most >= fewest)
}

/// Whether a console program can store to buffer memory: it has a buffer,
/// typed-buffer, scalar-memory, flat or global store or atomic, or code
/// that is not all known (an instruction of those kinds outside our table,
/// an indirect jump, code that does not decode). Stores to textures
/// (image instructions) and to the program's own scratch memory do not
/// count: neither reaches a buffer's host copy. After upstream #413,
/// which leaves scalar-memory stores out and counts image stores.
fn stores(program: &larp_shader::NativeProgram) -> bool {
    use larp_shader::gfx10::{Encoding, decode};
    let Ok(code) = decode(&program.code) else {
        return true;
    };
    code.iter().any(|i| {
        let name = i.name();
        match i.encoding {
            Encoding::Mubuf
            | Encoding::Mtbuf
            | Encoding::Smem
            | Encoding::Flat
            | Encoding::Global => name.is_none_or(|n| {
                (n.contains("store") || n.contains("atomic")) && !n.contains("scratch")
            }),
            Encoding::Sop1 => name.is_none_or(|n| matches!(n, "s_setpc_b64" | "s_swappc_b64")),
            _ => false,
        }
    })
}

/// Whether a console program that translated has a store or an atomic through a buffer view. Unlike
/// [`stores`] a jump does not count: the translation holds all the code it runs, and only that code
/// was looked at.
fn stores_views(program: &larp_shader::NativeProgram) -> bool {
    use larp_shader::gfx10::{Encoding, decode};
    let Ok(code) = decode(&program.code) else {
        return true;
    };
    code.iter().any(|i| {
        matches!(i.encoding, Encoding::Mubuf | Encoding::Mtbuf)
            && i.name().is_none_or(|n| (n.contains("store") || n.contains("atomic")) && !n.contains("scratch"))
    })
}

/// Whether a console program can store to a texture through unordered
/// access: an image store or atomic, or code that does not decode. With
/// [`stores`] these are all of a program's unordered-access writes.
fn stores_images(program: &larp_shader::NativeProgram) -> bool {
    use larp_shader::gfx10::{Encoding, decode};
    let Ok(code) = decode(&program.code) else {
        return true;
    };
    code.iter().any(|i| {
        matches!(i.encoding, Encoding::Mimg) && i.name().is_none_or(|n| n.contains("store") || n.contains("atomic"))
    })
}

/// Whether a console program can store through a raw address (title
/// memory by address, `memory.rs`): a flat, global or scalar-memory store
/// or atomic, or code that is not all known. A program that reads by
/// address and stores only through its views writes no copy of title
/// memory by address.
fn stores_by_address(program: &larp_shader::NativeProgram) -> bool {
    use larp_shader::gfx10::{Encoding, decode};
    let Ok(code) = decode(&program.code) else {
        return true;
    };
    code.iter().any(|i| {
        let name = i.name();
        match i.encoding {
            Encoding::Smem | Encoding::Flat | Encoding::Global => {
                name.is_none_or(|n| (n.contains("store") || n.contains("atomic")) && !n.contains("scratch"))
            }
            Encoding::Sop1 => name.is_none_or(|n| matches!(n, "s_setpc_b64" | "s_swappc_b64")),
            _ => false,
        }
    })
}

#[repr(C)]
struct Pipeline {
    object: Object,
    packet: [u32; 8],
    /// Each used stage's container.
    shaders: Vec<Arc<Shader>>,
    /// Whether a list has bound it yet (its shaders are logged then).
    bound: std::sync::atomic::AtomicBool,
    /// What its host pipeline is made from, and the host pipeline once made
    /// (by a worker: the title may release the pipeline meanwhile).
    host: Arc<make::Pending>,
    /// Its quad mask variant's ([`quad_pipeline`]): the one queued at the
    /// start if the list had it (`make::listed`), else queued when a draw
    /// first asks for it.
    quad: OnceLock<Arc<make::Pending>>,
    /// One of the ray-tracing structure builder's ([`of_builder`]): never made nor run.
    builder: bool,
}
const _: () = assert!(offset_of!(Pipeline, packet) == 0x10);

/// Stage names, in description order.
const GRAPHICS_STAGES: [&str; 5] = ["vertex", "pixel", "domain", "hull", "geometry"];

fn pipeline<'a>(this: This) -> &'a Pipeline {
    // SAFETY: the title passes one of our pipelines.
    unsafe { &*this.cast::<Pipeline>() }
}

/// List method: logs each pipeline's shaders the first time a list binds
/// it, so a run lists the shaders its frames need first.
pub(crate) fn bound(this: This) {
    if this.is_null() {
        return;
    }
    let p = pipeline(this);
    if p.bound.swap(true, std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    let frame = crate::frame::current();
    for shader in &p.shaders {
        tracing::trace!(pipeline = ?this, frame, stage = shader.stage, size = shader.container.len(), hash = %shader.hash, "pipeline: first bind");
    }
}

/// The host pipeline of a title pipeline; `None` if one of its shaders does
/// not translate, the host refuses it, or it is still being made (its first
/// use starts that, see [`make`]).
pub(crate) fn host_pipeline<'a>(this: This) -> Option<&'a host::HostPipeline> {
    if this.is_null() {
        return None;
    }
    make::ready(&pipeline(this).host)
}

/// The quad mask variant of a title pipeline's host pipeline: its pixel
/// program's variant in place of the program (`Shader::quad_translated`), or a
/// pixel stage that kills by the mask where it has none, and the sample mask
/// all enabled (the quad mask takes the pipeline's place). Queued on first use;
/// `None` while it is being made, or if it cannot be made.
pub(crate) fn quad_pipeline<'a>(this: This) -> Option<&'a host::HostPipeline> {
    if this.is_null() {
        return None;
    }
    let p = pipeline(this);
    let quad = p.quad.get_or_init(|| make::shared(make::Pending::quad_of(&p.host)));
    // (geneva, 26 Dec 2026: one that is not made is made beside the game too, the draw whole for the picture or two.)
    if beside_on() && !make::is_made(quad) && crate::frame::settled() && make::beside(quad) {
        return None;
    }
    make::ready(quad)
}

/// `draws_beside`.
fn beside_on() -> bool {
    static ON: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| {
        let on = larp_core::config::active().draws_beside.unwrap_or(false);
        if on {
            tracing::info!("pipelines: a draw to the scene never waits for a compile, it is left out until then (draws_beside)");
        }
        on
    });
    *ON
}

/// Whether a draw with title pipeline `this` is left out for now ([`make::beside`]); `scene` is asked, only where its
/// pipeline is not made, whether the draw goes to the scene's own pictures.
pub(crate) fn left_for_now(this: This, scene: impl FnOnce() -> bool) -> bool {
    if this.is_null() || !beside_on() {
        return false;
    }
    let host = &pipeline(this).host;
    !make::is_made(host) && make::of_a_model(host) && crate::frame::settled() && scene() && make::beside(host)
}

pub(crate) use make::{beside_line, waited_for};

/// Host pipelines queued and not made yet.
pub(crate) fn making() -> u64 {
    make::waiting()
}

/// The compute pipelines among those.
pub(crate) fn computing() -> u64 {
    make::computing()
}

/// Host pipelines, for the performance panel: made (compiled by the
/// driver) and loaded from the library since the start; being made now (our
/// translation and the driver's compile), and queued and not made yet.
pub(crate) fn host_counts() -> [u64; 4] {
    use std::sync::atomic::Ordering::Relaxed;
    [blobs::MADE.load(Relaxed), blobs::LOADED.load(Relaxed), make::making_now(), make::waiting()]
}

mod exclusions;
use exclusions::skipped_shader;
pub(crate) use exclusions::is_skipped;
pub(crate) use exclusions::{DROP_NO_HOST, note_direct_drop, note_indirect_drop, take_drops_line};
#[cfg(feature = "diagnostics")]
pub(crate) use exclusions::{note_drop, note_why, note_why_of, take_drops};

/// The stage's container, if it has one.
fn copy(stage: &'static str, code: &Bytecode) -> Option<Arc<Shader>> {
    if code.code.is_null() || code.size == 0 {
        return None;
    }
    // SAFETY: the title passes `size` bytes of shader code.
    Some(shader(stage, unsafe {
        std::slice::from_raw_parts(code.code, code.size)
    }))
}

fn hand_out(
    shaders: Vec<Arc<Shader>>,
    graphics: Option<Box<host::GraphicsState>>,
    mut record: created::Record,
    iid: *const Iid,
    out: *mut This,
) -> HRESULT {
    tracing::trace!(?shaders, "pipeline: created");
    let host = make::Pending::new(shaders.clone(), graphics);
    // (geneva, Intel port: and, with host ray tracing left off, the programs with ray queries.)
    let builder = of_builder(&shaders) || (crate::rt::off() && of_queries(&shaders));
    // The structure builder's are never made; every other is queued for
    // the workers now, and listed for the next start.
    let host = if builder || shaders.is_empty() {
        Arc::new(host)
    } else {
        for s in &shaders {
            record.shader(s);
        }
        created::note(host.key(), &record, &shaders);
        make::created(host)
    };
    let quad = OnceLock::new();
    let pipeline = Box::new(Pipeline {
        object: Object::new(&FUNCTIONS),
        packet: [0; 8],
        host,
        quad,
        builder,
        shaders,
        bound: std::sync::atomic::AtomicBool::new(false),
    });
    object::hand_out(PIPELINE, pipeline, iid, &PIPELINE_IIDS, out)
}

/// Device method.
pub(crate) extern "system" fn create_graphics(
    _: This,
    desc: *const GraphicsHead,
    iid: *const Iid,
    out: *mut This,
) -> HRESULT {
    // SAFETY: the title passes a description (null is tolerated).
    let Some(desc) = (unsafe { desc.as_ref() }) else {
        return E_INVALIDARG;
    };
    let stages = GRAPHICS_STAGES.iter().zip(&desc.stages);
    let shaders = stages.filter_map(|(s, c)| copy(s, c)).collect();
    hand_out(shaders, None, created::Record::new(false), iid, out)
}

/// Device method.
pub(crate) extern "system" fn create_compute(
    _: This,
    desc: *const ComputeHead,
    iid: *const Iid,
    out: *mut This,
) -> HRESULT {
    // SAFETY: the title passes a description (null is tolerated).
    let Some(desc) = (unsafe { desc.as_ref() }) else {
        return E_INVALIDARG;
    };
    hand_out(
        copy("compute", &desc.stage).into_iter().collect(),
        None,
        created::Record::new(false),
        iid,
        out,
    )
}

/// Device method 0x1f0: the plain compute description plus console
/// extensions `(desc, extension count, extensions, iid, out)`.
/// shortcut: the extensions (console shader settings) are ignored, as is
/// the rest of the description.
pub(crate) extern "system" fn create_compute_x(
    this: This,
    desc: *const ComputeHead,
    _extensions: u32,
    _extended: *const u8,
    iid: *const Iid,
    out: *mut This,
) -> HRESULT {
    create_compute(this, desc, iid, out)
}

/// A pipeline described as a stream: its size and the subobjects, each a
/// type then its data, padded to 8 bytes.
#[repr(C)]
pub(crate) struct StreamDesc {
    size: usize,
    stream: *const u8,
}

/// A subobject type's size (type included), and the stage it is if it is a
/// shader. The console numbers amplification and mesh shaders 23 and 24
/// (PC: 24 and 25); its own types from 25 on are not sized yet.
fn subobject(kind: u32) -> Option<(usize, Option<&'static str>)> {
    let stage = |name| Some((24, Some(name)));
    match kind {
        1 => stage("vertex"),
        2 => stage("pixel"),
        3 => stage("domain"),
        4 => stage("hull"),
        5 => stage("geometry"),
        6 => stage("compute"),
        23 => stage("amplification"),
        24 => stage("mesh"),
        0 => Some((16, None)),
        12 | 19 => Some((24, None)),
        7 | 15 => Some((40, None)),
        8 => Some((336, None)),
        10 => Some((48, None)),
        11 => Some((56, None)),
        17 => Some((16, None)),
        21 => Some((64, None)),
        22 => Some((32, None)),
        9 | 13 | 14 | 16 | 18 | 20 => Some((8, None)),
        _ => None,
    }
}

/// Device method: a pipeline from a stream; the shaders are kept, and the
/// graphics state for the host pipeline.
pub(crate) extern "system" fn create_stream(
    _: This,
    desc: *const StreamDesc,
    iid: *const Iid,
    out: *mut This,
) -> HRESULT {
    // SAFETY: the title passes a description (null is tolerated).
    let Some(desc) = (unsafe { desc.as_ref() }) else {
        return E_INVALIDARG;
    };
    if desc.stream.is_null() {
        return E_INVALIDARG;
    }
    let mut shaders = Vec::new();
    let mut graphics = host::GraphicsState::default();
    let mut record = created::Record::new(true);
    let mut at = 0;
    while at + 8 <= desc.size {
        // SAFETY: inside the stream the title passes.
        let kind = unsafe { desc.stream.add(at).cast::<u32>().read_unaligned() };
        let Some((size, stage)) = subobject(kind) else {
            tracing::warn!(
                kind,
                at,
                "pipeline subobject: of unknown size, the rest of the description is ignored"
            );
            break;
        };
        if let Some(stage) = stage {
            // SAFETY: a shader subobject has its bytecode at +8.
            let code = unsafe { &*desc.stream.add(at + 8).cast::<Bytecode>() };
            shaders.extend(copy(stage, code));
        }
        // SAFETY: a whole subobject of this kind, `size` bytes, lies at `at`.
        unsafe {
            if graphics.read(kind, desc.stream.add(at)) {
                record.subobject(kind, desc.stream.add(at), size);
            }
        }
        at += size;
    }
    hand_out(shaders, Some(Box::new(graphics)), record, iid, out)
}

extern "system" fn query(this: This, iid: *const Iid, out: *mut This) -> HRESULT {
    let found = object::is(iid, &PIPELINE_IIDS).then_some(this);
    object::answer(PIPELINE, iid, found, out)
}
extern "system" fn release(this: This) -> u32 {
    object::release_boxed::<Pipeline>(this)
}

/// IUnknown 3, object 4, device child 1, pipeline 3.
static FUNCTIONS: Table<24> = {
    let mut f = object::d3d12_object(object::missing_table::<PIPELINE, 24>());
    f[0] = query as *const ();
    f[2] = release as *const ();
    f[7] = object::parent_device as *const (); // 0x38
    Table(f)
};

mod alone;
mod blobs;
pub(crate) use blobs::{passed_over, saved_alone};
mod created;

/// The containers in the bytes of a stored list of programs, by their hash as logged (`crate::cardexport`).
#[cfg(test)]
pub(crate) fn created_containers(bytes: &[u8]) -> std::collections::HashMap<String, Vec<u8>> {
    created::parse_shaders(bytes).0
}
pub(crate) mod host;
mod make;
mod memguard;
mod overdue;
mod twins;
pub(crate) use memguard::commit_growth;

/// Has the blobs' writer append to the lists of the title's creations
/// (`blobs::save_soon`); called by the host's sweep.
pub(crate) fn save_lists_soon() {
    blobs::save_soon();
}

/// The pipelines' part of the report when the host device is removed
/// (`blobs::removal_note`).
pub(crate) fn removal_note() -> String {
    blobs::removal_note()
}

/// `dump` prints every thread's stack (`larp_loader::dump_stacks`); the
/// stall observer calls it once a run, at its second report of a stall
/// (`crate::stall`).
pub fn stacks_at_stall(dump: fn()) {
    crate::stall::stacks_with(dump);
}

/// Keeps compiled host pipelines, and the list of the pipelines the title
/// creates, in `dir` (a folder of the cache) across runs.
pub fn use_pipeline_cache(dir: std::path::PathBuf) {
    blobs::use_pipeline_cache(dir);
}

/// The title's watchdog heartbeat is at `at` (`larp_loader::watchdog_heartbeat`):
/// while the title's threads wait for pipelines it is fed ([`make`]).
pub fn feed_watchdog_at(at: usize) {
    make::feed_watchdog_at(at);
}

/// Builds one listed compute program by itself, with no title running (`larp build`).
pub fn build_listed(hash: &str) -> Result<(f64, u64), String> {
    alone::build(hash)
}

/// Builds the draw pipelines a file names, with no title running (`larp build-draws`).
/// `drawn`: and notes them as drawn with, for the next starts.
pub fn build_draws(names: &str, workers: usize, drawn: bool, say: impl Fn(String) + Sync) -> Result<String, String> {
    alone::draws(names, workers, drawn, say)
}

/// Puts every translation a run can ask for into the shader cache, with no title running (`larp translate-ahead`).
pub fn translate_ahead(workers: usize, say: impl Fn(String) + Sync) -> Result<String, String> {
    alone::translations(workers, say)
}

/// A run's loading of the listed pipelines with no title running (`larp load-listed`).
/// `plain`: a text that names the mesh pipelines whose stand-ins (`crate::plain`) are compiled with it.
pub fn load_listed(ask: usize, refresh: usize, plain: Option<&str>, say: impl Fn(String) + Sync) -> Result<(), String> {
    if let Some(names) = plain {
        say(format!("stand-ins without the mesh stage: for the pipelines of {} pairs of programs", crate::plain::want(names)));
    }
    make::start_alone(ask, refresh, say)
}

/// Whether the title is kept at its menu while its pipelines are made
/// (`make::holding_input`).
pub fn holding_input() -> bool {
    make::holding_input()
}

/// geneva: whether the title's render phases have been built: its session has started
/// (`make::phases_built`).
pub fn phases_built() -> bool {
    make::phases_built()
}

/// Holds the calling title thread until every queued pipeline is made
/// (`make::wait_until_all_made`).
pub fn wait_until_all_made() {
    make::wait_until_all_made();
}

/// Before the host device is made (`blobs::prepare_host`).
pub(crate) fn prepare_host() {
    blobs::prepare_host();
}

/// At the end of a run: the pipelines' blobs still queued are written
/// (`blobs::end`), and the title's creations the lists on disk lack
/// (`created::save`).
pub fn save_pipeline_cache() {
    blobs::end();
    blobs::save_created();
}

/// The diagnostics report's line of the pipeline blobs (`blobs::report`).
#[cfg(feature = "diagnostics")]
pub(crate) fn blobs_report() {
    blobs::report();
}

/// Pixel programs translated (or taken from the cache) whose killed lanes go on with their
/// quad, and their kills (`larp_shader::emit::live_quad_kills`).
#[cfg(feature = "diagnostics")]
static LIVE_QUADS: [std::sync::atomic::AtomicU64; 2] = [const { std::sync::atomic::AtomicU64::new(0) }; 2];

/// Compute programs translated (or taken from the cache), not replaced, whose console waves run
/// as two host waves that meet around their LDS accesses, with their meetings made and left out
/// (`larp_shader::emit::HostShader::lds_meetings`).
#[cfg(feature = "diagnostics")]
static LDS_MEETINGS: [std::sync::atomic::AtomicU64; 3] = [const { std::sync::atomic::AtomicU64::new(0) }; 3];

/// The diagnostics report's line of [`LDS_MEETINGS`].
#[cfg(feature = "diagnostics")]
pub(crate) fn lds_meetings_report() {
    use std::sync::atomic::Ordering::Relaxed;
    tracing::debug!(
        "compute programs whose console waves are two host waves meeting around their LDS accesses: {} \
         translated since the start, {} meetings made in them and {} left out where no LDS write lies since \
         they met (each named in a line \"console waves in two host waves\")",
        LDS_MEETINGS[0].load(Relaxed),
        LDS_MEETINGS[1].load(Relaxed),
        LDS_MEETINGS[2].load(Relaxed)
    );
}

/// Programs translated (or taken from the cache) that read other lanes as the console's lanes, and
/// those instructions, by kind (`larp_shader::emit::lane_reads`): pixel reads within a quad,
/// compute samples with implicit derivatives, `ds_bpermute_b32` in a compute wave of 64.
#[cfg(feature = "diagnostics")]
static LANE_READS: [std::sync::atomic::AtomicU64; 6] = [const { std::sync::atomic::AtomicU64::new(0) }; 6];

/// The diagnostics report's line of [`LANE_READS`].
#[cfg(feature = "diagnostics")]
pub(crate) fn lane_reads_report() {
    use std::sync::atomic::Ordering::Relaxed;
    let n = |k: usize| LANE_READS[k].load(Relaxed);
    tracing::debug!(
        "cross-lane reads as the console's, translated since the start: pixel programs reading within their \
         quads through quad operations (helper lanes included) {} ({} reads); compute programs sampling by \
         gradients from their quads {} ({} samples); compute programs permuting within each half of a wave of \
         64 {} ({} permutes)",
        n(0),
        n(1),
        n(2),
        n(3),
        n(4),
        n(5)
    );
}

/// The diagnostics report's line of [`LIVE_QUADS`].
#[cfg(feature = "diagnostics")]
pub(crate) fn live_quads_report() {
    use std::sync::atomic::Ordering::Relaxed;
    tracing::debug!(
        "pixel programs whose killed lanes go on with their quad (structure::live_quad_sources): {} \
         translated since the start, {} kills in them (each named in a line \"killed lanes go on \
         with their quad\")",
        LIVE_QUADS[0].load(Relaxed),
        LIVE_QUADS[1].load(Relaxed)
    );
}
