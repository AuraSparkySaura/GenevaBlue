//! Exports the two data symbols the D3D12 loader reads to pick the Agility
//! SDK's runtime (`src/agility.rs`), and compiles the replacement shaders.
//!
//! The replacement shaders (`shaders/replace/`) are loaded
//! by the layer from `target/shader-replace/`, compiled. They are compiled
//! here so that no build of the program leaves them out or behind their
//! sources: each `<16 hex>.<stage>.hlsl` into `<16 hex>.<stage>.dxil` when
//! that is missing or older than the source or than any include (`*.hlsli`,
//! `*.h` under `shaders/`); and a `.views` or `.interface` file beside a
//! source is copied beside the output. A file that fails, or is misnamed,
//! fails the build.
//!
//! The compiler is dxc: the one `DXC` names, else on a Windows host the
//! newest of the Windows Kits, else `dxc` on the path. Flags: `-O3` (dxc's
//! default, stated); validation on, which also writes the container's hash
//! (native D3D12 refuses a container without one outside developer mode);
//! `-Qstrip_reflect` drops the reflection part, which no runtime reads.
//! A source that names a 16-bit type is compiled with `-enable-16bit-types`.
//!
//! geneva: and the second versions written by hand, `shaders/second/<16 hex>.<group>.compute.hlsl`, into
//! `target/shader-second/` ([`second_versions`]), the folder the setting `arc_twins` names.
//!
//! The script runs again when anything under `shaders/` changes, and when
//! the output folder does: a compiled file taken out of it (to see a fault
//! go with a replacement) is put back by the next build. A build that
//! wrote into that folder is therefore followed by one more run of the
//! script, which writes nothing.

mod build_hits;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::SystemTime;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=build_hits.rs");
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        println!("cargo:rustc-link-arg-bins=/EXPORT:D3D12SDKVersion,DATA");
        println!("cargo:rustc-link-arg-bins=/EXPORT:D3D12SDKPath,DATA");
    }
    replacements();
}

/// A replacement's stage names and dxc's target profiles.
const STAGES: [(&str, &str); 4] = [("compute", "cs_6_6"), ("pixel", "ps_6_6"), ("vertex", "vs_6_6"), ("mesh", "ms_6_6")];

/// The target profile of a file named `<16 hex>.<stage>` (without its
/// extension); `None` for any other name.
fn profile(name: &str) -> Option<&'static str> {
    let (hash, stage) = name.split_once('.')?;
    if hash.len() != 16 || !hash.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
        return None;
    }
    STAGES.iter().find(|(s, _)| *s == stage).map(|(_, p)| *p)
}

fn modified(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

/// The newest include under `dir`, by modification time.
fn newest_include(dir: &Path, newest: &mut Option<SystemTime>) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            newest_include(&path, newest);
        } else if matches!(path.extension().and_then(|e| e.to_str()), Some("hlsli" | "h")) {
            *newest = (*newest).max(modified(&path));
        }
    }
}

fn dxc() -> PathBuf {
    if let Some(named) = std::env::var_os("DXC").filter(|d| !d.is_empty()) {
        return named.into();
    }
    #[cfg(windows)]
    {
        let kits = Path::new(r"C:\Program Files (x86)\Windows Kits\10\bin");
        let mut found: Vec<PathBuf> = std::fs::read_dir(kits)
            .into_iter()
            .flatten()
            .flatten()
            .map(|version| version.path().join("x64").join("dxc.exe"))
            .filter(|exe| exe.is_file())
            .collect();
        found.sort();
        if let Some(newest) = found.pop() {
            return newest;
        }
    }
    "dxc".into()
}

/// One file compiled; written beside the output and renamed, so a reader
/// never sees half a file, and on failure the old output stays. One with a
/// ray query that reads what was hit without asking whether anything was is
/// a failure too (`build_hits.rs` says why).
fn compile(dxc: &Path, from: &Path, to: &Path, profile: &str) -> Result<(), String> {
    // (Two builds side by side compile into the same folder: each has a file of its own until it is whole.)
    let part = to.with_extension(format!("dxil.{}.part", std::process::id()));
    let halves = std::fs::read_to_string(from).is_ok_and(|text| text.contains("float16_t") || text.contains("int16_t"));
    let run = Command::new(dxc)
        .args(["-nologo", "-T", profile, "-E", "main", "-HV", "2021", "-O3", "-Qstrip_reflect"])
        .args(halves.then_some("-enable-16bit-types"))
        .arg(from)
        .arg("-Fo")
        .arg(&part)
        .output()
        .map_err(|e| format!("dxc ({}) did not start: {e}; name the compiler in DXC", dxc.display()))?;
    if !run.status.success() {
        return Err(format!("{}:\n{}", from.display(), String::from_utf8_lossy(&run.stderr)));
    }
    if std::fs::read(&part).is_ok_and(|bytes| requires_ray_queries(&bytes)) {
        let run = Command::new(dxc).args(["-nologo", "-dumpbin"]).arg(&part).output().map_err(|e| format!("{}: {e}", dxc.display()))?;
        let text = String::from_utf8_lossy(&run.stdout);
        if !text.contains("\ndefine void @") {
            return Err(format!("{}: compiled, and its code could not be read back to check its ray queries", from.display()));
        }
        let open = build_hits::reads_without_a_hit(&text);
        if let Some(first) = open.first() {
            return Err(format!(
                "{}: {} reads of what a ray hit that a miss can reach (build_hits.rs: the card is lost); put them behind \
                 `if (q.CommittedStatus() != COMMITTED_NOTHING)`; the first: {first}",
                from.display(),
                open.len()
            ));
        }
    }
    match std::fs::rename(&part, to) {
        // The other build was quicker, or holds the file: what is there came from the same source.
        Err(_) if modified(to) >= modified(from) => std::fs::remove_file(&part).or(Ok(())),
        done => done.map_err(|e| format!("{}: {e}", to.display())),
    }
}

fn replacements() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..");
    let shaders = repo.join("shaders");
    let sources = shaders.join("replace");
    let out = repo.join("target").join("shader-replace");
    println!("cargo:rerun-if-changed={}", shaders.display());
    println!("cargo:rerun-if-changed={}", out.display());
    println!("cargo:rerun-if-env-changed=DXC");
    let Ok(entries) = std::fs::read_dir(&sources) else {
        return;
    };
    let mut files: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    files.sort();
    std::fs::create_dir_all(&out).unwrap_or_else(|e| panic!("{}: {e}", out.display()));
    let mut include = None;
    newest_include(&shaders, &mut include);
    let mut compiler: Option<PathBuf> = None;
    let mut failed: Vec<String> = Vec::new();
    let mut made = std::collections::BTreeSet::new();
    for path in &files {
        let (Some(name), Some(kind)) =
            (path.file_stem().and_then(|s| s.to_str()), path.extension().and_then(|e| e.to_str()))
        else {
            continue;
        };
        if !matches!(kind, "hlsl" | "views" | "interface") {
            continue;
        }
        let Some(profile) = profile(name) else {
            failed.push(format!("{}: not named <16 hex digits>.<compute|pixel|vertex|mesh>.{kind}", path.display()));
            continue;
        };
        let from = modified(path);
        if kind != "hlsl" {
            let to = out.join(format!("{name}.{kind}"));
            made.extend(to.file_name().map(|name| name.to_os_string()));
            if modified(&to) < from
                && let Err(e) = std::fs::copy(path, &to)
            {
                failed.push(format!("{}: {e}", to.display()));
            }
            continue;
        }
        let to = out.join(format!("{name}.dxil"));
        made.extend(to.file_name().map(|name| name.to_os_string()));
        if modified(&to).is_some_and(|there| Some(there) >= from && Some(there) >= include) {
            continue;
        }
        if let Err(e) = compile(compiler.get_or_insert_with(dxc), path, &to, profile) {
            failed.push(e);
        }
    }
    // geneva: what no source stands for any more is taken out: the layer loads whatever the folder holds.
    for file in files_in(&out) {
        if !file.file_name().is_some_and(|name| made.contains(name))
            && let Err(e) = std::fs::remove_file(&file)
        {
            failed.push(format!("{}: {e}", file.display()));
        }
    }
    if failed.is_empty() {
        second_versions(&repo, include, &mut compiler, &mut failed);
    }
    assert!(failed.is_empty(), "replacement shaders:\n{}", failed.join("\n"));
}

/// geneva (27 Dec 2026): the second versions written by hand (`crates/larp-gpu/src/pipeline/twins.rs`): each
/// `shaders/second/<16 hex>.<group>.compute.hlsl` into the container of the same name in `target/shader-second/`.
/// One taken out of the sources is taken out there too: the layer loads whatever the folder holds.
fn second_versions(repo: &Path, include: Option<SystemTime>, compiler: &mut Option<PathBuf>, failed: &mut Vec<String>) {
    let out = repo.join("target").join("shader-second");
    println!("cargo:rerun-if-changed={}", out.display());
    std::fs::create_dir_all(&out).unwrap_or_else(|e| panic!("{}: {e}", out.display()));
    let mut made = std::collections::BTreeSet::new();
    for path in files_in(&repo.join("shaders").join("second")) {
        if path.extension().and_then(|e| e.to_str()) != Some("hlsl") {
            continue;
        }
        let Some(name) = path.file_stem().and_then(|s| s.to_str()) else { continue };
        let parts: Vec<&str> = name.split('.').collect();
        let profile = match parts.as_slice() {
            [hash, group, stage] if !group.is_empty() => profile(&format!("{hash}.{stage}")).filter(|_| *stage == "compute"),
            _ => None,
        };
        let Some(profile) = profile else {
            failed.push(format!("{}: not named <16 hex digits>.<group>.compute.hlsl", path.display()));
            continue;
        };
        let file = format!("{name}.dxil");
        let to = out.join(&file);
        made.insert(file);
        if modified(&to).is_some_and(|there| Some(there) >= modified(&path) && Some(there) >= include) {
            continue;
        }
        if let Err(e) = compile(compiler.get_or_insert_with(dxc), &path, &to, profile) {
            failed.push(e);
        }
    }
    for file in files_in(&out) {
        if !file.file_name().and_then(|n| n.to_str()).is_some_and(|n| made.contains(n))
            && let Err(e) = std::fs::remove_file(&file)
        {
            failed.push(format!("{}: {e}", file.display()));
        }
    }
}

/// geneva: whether a container asks for ray-tracing tier 1.1, which a ray
/// query needs: bit 20 of the 64 feature flags of its `SFI0` part, as
/// `larp_gpu::shader_replace` reads them. A DXBC container: `DXBC`, a
/// 16-byte digest, the version, its size, the count of its parts at byte
/// 28 and their offsets after it; a part is its four letters, its size and
/// its data.
fn requires_ray_queries(bytes: &[u8]) -> bool {
    let word = |at: usize| bytes.get(at..at + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize);
    if bytes.get(..4) != Some(b"DXBC".as_slice()) {
        return false;
    }
    let count = word(28).unwrap_or(0);
    (0..count).filter_map(|i| word(32 + 4 * i)).any(|part| {
        bytes.get(part..part + 4) == Some(b"SFI0".as_slice())
            && bytes.get(part + 8..part + 16).is_some_and(|f| {
                u64::from_le_bytes([f[0], f[1], f[2], f[3], f[4], f[5], f[6], f[7]]) & 0x10_0000 != 0
            })
    })
}

/// geneva: the files of a directory, not its subdirectories, sorted.
fn files_in(dir: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .map(|e| e.path())
        .collect();
    files.sort();
    files
}
