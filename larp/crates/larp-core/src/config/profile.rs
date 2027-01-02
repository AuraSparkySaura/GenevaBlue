//! Parse the entire profile before starting workers. Unset values remain distinct
//! from false, because some defaults depend on the adapter or a later budget.
use super::values::*;
use anyhow::{Context, Result, bail, ensure};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

#[derive(Default,Debug,Clone,Copy,PartialEq,Eq)]
pub enum Waits {
    #[default]
    Old,
    Planned,
}

static CURRENT: OnceLock<Profile> = OnceLock::new();

pub fn active() -> &'static Profile {
    CURRENT.get_or_init(|| {
        // Library-only scene and capture fixtures have no command-line main.
        let mut p = Profile::default();
        p.fog_test_out = std::env::var_os("LARP_FOG_TEST_OUT").map(PathBuf::from);
        if p.fog_test_out.is_none() && cfg!(debug_assertions) {
            p.capture = std::env::var_os("LARP_CAPTURE").map(PathBuf::from);
            p.live_skip = std::env::var_os("LARP_LIVE_SKIP").map(PathBuf::from);
            p.capture_frames = std::env::var("LARP_CAPTURE_FRAMES").ok();
        }
        p
    })
}

pub fn install(profile: Profile) -> Result<()> {
    CURRENT
        .set(profile)
        .map_err(|_| anyhow::anyhow!("configuration already initialized"))
}

/// The file that is in the cache's folder `cache` while Intel's frame generation is being set up (`larp_gpu::xefg`), and stays
/// there when the run ended meanwhile.
pub fn unfinished_setup(cache: &Path) -> PathBuf {
    cache.join("frame-generation-setup.txt")
}

/// The file that is in the cache's folder `cache` while the pipelines saved there were made with Windows' developer mode off: the
/// graphics driver builds a program in full before it is used only where that is on (`background_work = off`).
pub fn quick_builds(cache: &Path) -> PathBuf {
    cache.join("made-without-developer-mode.txt")
}

/// What that file says after a run in which the card ended nothing more of what it was given.
pub const CARD_STOOD: &str = "The graphics card did not finish its work.";

/// What that file says after a run that stood still when frame generation made its first pictures.
pub const STOOD_STILL: &str = "The game stood still when Intel's frame generation made its first pictures.";

// Process handoff is not user input and must never be accepted in a profile.
pub const PREVIOUS: &str = "LARP_RELAUNCHED_FROM";
pub fn inherit(command: &mut std::process::Command, handle: usize) {
    command.env(PREVIOUS, handle.to_string());
}
pub fn previous() -> Option<usize> {
    std::env::var(PREVIOUS).ok()?.parse().ok()
}

// Fixed-size membership table for phase selection on the draw path.
fn phase_mask(value: &str) -> Result<[u64; 4]> {
    if value.trim().eq_ignore_ascii_case("all") {
        return Ok([u64::MAX; 4]);
    }
    let mut mask = [0u64; 4];
    for item in value.split(',') {
        let item = item.trim();
        ensure!(!item.is_empty() && item.bytes().all(|b| b.is_ascii_digit()), "expected phase numbers or all");
        let id: usize = item.parse::<u8>().context("phase outside 0..255")?.into();
        mask[id / 64] |= 1u64 << (id % 64);
    }
    Ok(mask)
}

macro_rules! options {
    ($value:ident,$reference:ident; $($name:ident : $ty:ty = $parse:expr;)+) => {
        #[derive(Debug,Default)]
        pub struct Profile {
            $(pub $name: Option<$ty>,)+
            pub picture: Option<String>,
        }

        impl Profile {
            fn assign(&mut self,key:&str,$value:&str,$reference:Option<&Path>) -> Result<()> {
                match key {
                    $(stringify!($name) => {
                        ensure!(self.$name.is_none(),"duplicate key");
                        self.$name=Some($parse);
                    })+
                    _=>bail!("unknown key"),
                }
                Ok(())
            }

            fn knows(key: &str) -> bool {
                matches!(key, $(stringify!($name))|+)
            }

            fn clear(&mut self, key: &str) -> Result<()> {
                match key {
                    $(stringify!($name) => self.$name = None,)+
                    _=>bail!("unknown key"),
                }
                Ok(())
            }

            /// `key` as text, to compare two profiles by.
            fn told(&self, key: &str) -> Option<String> {
                match key {
                    $(stringify!($name) => self.$name.as_ref().map(|v| format!("{v:?}")),)+
                    _=>None,
                }
            }
        }
    }
}

options! {value,reference;
    waits: Waits = match value { "old"=>Waits::Old, "planned"=>Waits::Planned, _=>bail!("expected old or planned") };
    aftermath: PathBuf = resolve(value,reference)?;
    aftermath_path: PathBuf = resolve(value,reference)?;
    alias_pool_dump: bool = flag(value)?;
    alias_share: bool = flag(value)?;
    alloc_rest: u64 = bounded(value,1,60)?;
    allocator_per_list: bool = flag(value)?;
    allocators_ahead: u64 = bounded(value,1,4096)?;
    arc_d3d_audit: bool = flag(value)?;
    arc_depth_layout: bool = flag(value)?;
    arc_exec_boundaries: bool = flag(value)?;
    arc_single_charge: bool = flag(value)?;
    arc_single_record: bool = flag(value)?;
    arc_wire_coverage: bool = flag(value)?;
    arc_pass_times: bool = flag(value)?;
    arc_timers: String = choice(value, "always|trial|phases")?;
    arc_twins: PathBuf = resolve(value,reference)?;
    arc_plain_mesh: bool = flag(value)?;
    arc_native_models: PathBuf = resolve(value,reference)?;
    arc_twins_when: String = choice(value, "always|trial")?;
    arc_detail_phase: [u64; 4] = phase_mask(value)?;
    arc_queue_audit: bool = flag(value)?;
    arc_queue_disjoint: bool = flag(value)?;
    arc_retire_unused: bool = flag(value)?;
    pipe_stats: bool = flag(value)?;
    present_gaps: bool = flag(value)?;
    show_even: bool = flag(value)?;
    arc_sync_scopes: bool = flag(value)?;
    arc_unmap_wait: bool = flag(value)?;
    arc_mips_on_copy: bool = flag(value)?;
    arc_named_waits: bool = flag(value)?;
    one_list: bool = flag(value)?;
    one_list_units: u32 = bounded(value,64,4096)?;
    side_by_side: bool = flag(value)?;
    frames_out: u32 = bounded(value,0,64)?;
    ask_why: bool = flag(value)?;
    auto_enter: bool = flag(value)?;
    background_work: String = choice(value, "on|off|0")?;
    borderless: bool = flag(value)?;
    cache_dir: PathBuf = resolve(value,reference)?;
    capture: PathBuf = resolve(value,reference)?;
    capture_frames: String = checked(value,"frames")?;
    capture_world: bool = presence(value)?;
    capture_world_every: u64 = bounded(value,1,u64::MAX)?;
    card_marks: bool = flag(value)?;
    card_times: bool = flag(value)?;
    check_sweep: bool = flag(value)?;
    clamp_ahead: bool = flag(value)?;
    clamp_batch: String = choice(value, "off|0|1|on|draws|all")?;
    clamp_keep: u32 = bounded(value, 0, 2)?;
    clamp_room_kb: u64 = bounded(value,48,4096)?;
    clutter_range: bool = flag(value)?;
    command_memory: String = choice(value, "keep|on|1|0|off")?;
    command_times: f64 = bounded(value,0.000000000000001,1.0e15)?;
    code_let_go: bool = flag(value)?;
    commit_growth: bool = flag(value)?;
    compile_commit_floor_mb: u64 = value.parse()?;
    compile_cost_mb: u64 = value.parse()?;
    compile_guard: bool = flag(value)?;
    compile_journal: PathBuf = resolve(value,reference)?;
    clock_step_ms: String = choice(value, "100|125|150|200|250")?;
    compile_limit_s: u64 = value.parse()?;
    compile_memory_floor_mb: u64 = value.parse()?;
    composite_2x1: bool = flag(value)?;
    compute_fresh: bool = flag(value)?;
    compute_on_demand: bool = flag(value)?;
    compute_queue: bool = flag(value)?;
    copy_queue: bool = flag(value)?;
    cores: String = choice(value, "fast|free|title|wide")?;
    d3d12_debug: bool = presence(value)?;
    d3d12_dred: bool = presence(value)?;
    d3d12_gbv: bool = presence(value)?;
    dark_edges: bool = flag(value)?;
    data_dir: PathBuf = resolve(value,reference)?;
    display_size: String = checked(value,"display")?;
    dlss_jitter: String = choice(value, "negate|normal")?;
    dlss_log: bool = flag(value)?;
    dlss_path: PathBuf = resolve(value,reference)?;
    dlss_preset: String = checked(value,"preset")?;
    draws_on_demand: PathBuf = resolve(value,reference)?;
    draws_beside: bool = flag(value)?;
    dred_labels_only: bool = flag(value)?;
    dred_notes: bool = flag(value)?;
    drop_entity_types: String = checked(value,"types")?;
    dstorage_cache_check: bool = flag(value)?;
    dstorage_cache_gb: u64 = bounded(value,0,17179869183)?;
    direct_reads: bool = flag(value)?;
    dump_draw_bytes: String = checked(value,"follows")?;
    dump_targets: bool = presence(value)?;
    dxil: PathBuf = resolve(value,reference)?;
    edge_smooth: f32 = bounded(value,0.0,1.0)?;
    edge_smooth_when: String = choice(value, "always|trial")?;
    emit_dump: PathBuf = resolve(value,reference)?;
    empty_dispatch: bool = flag(value)?;
    entity_census: bool = flag(value)?;
    exposure_wait: String = choice(value, "off|pair|four")?;
    f16_exact: bool = flag(value)?;
    fade: String = choice(value, "title|whole|turn")?;
    clamp_budget: String = choice(value, "card|mapped")?;
    far_drop: String = checked(value,"distances")?;
    far_drop_when: String = choice(value, "always|trial")?;
    far_least: f32 = bounded(value,0.0,1.0)?;
    far_plants: String = checked(value,"plants")?;
    far_view: String = checked(value,"view")?;
    far_whole: String = checked(value,"view")?;
    fg_min_fps: u32 = bounded(value,10,60)?;
    finer_textures: f32 = bounded(value,0.0,1.0)?;
    flags_live: PathBuf = resolve(value,reference)?;
    flags_on: String = checked(value,"flags")?;
    fsr_restart_ms: u32 = bounded(value,1,60_000)?;
    fog: String = checked(value,"fog")?;
    fog_test_out: PathBuf = resolve(value,reference)?;
    fps_cap: u32 = bounded(value,10,240)?;
    frame_generation: String = choice(value, "off|2x|3x|4x|0|1|2|3|4")?;
    frame_generator: String = choice(value, "dlss|fsr|xess|1|2|3")?;
    frame_rate: u32 = bounded(value,1,1000)?;
    fsr_path: PathBuf = resolve(value,reference)?;
    xess_mask: bool = flag(value)?;
    xess_path: PathBuf = resolve(value,reference)?;
    game_dir: PathBuf = resolve(value,reference)?;
    gpu_timing: bool = presence(value)?;
    half_phases: String = checked(value,"phases")?;
    half_shaders: PathBuf = resolve(value,reference)?;
    pair_shaders: PathBuf = resolve(value,reference)?;
    note_values: PathBuf = resolve(value,reference)?;
    reel: PathBuf = resolve(value,reference)?;
    heap_check: bool = flag(value)?;
    hide_covered: bool = flag(value)?;
    host_max_wave: u32 = choice(value, "32|64")?.parse()?;
    indirect_check: bool = flag(value)?;
    indirect_clamp: bool = flag(value)?;
    indirect_clamp_skip: String = checked(value,"kinds")?;
    indirect_budget_log2: u32 = value.parse()?;
    indirect_groups: u32 = value.parse()?;
    indirect_one_d: u32 = value.parse()?;
    indirect_gather: String = choice(value, "bound|whole")?;
    indirect_stats: bool = flag(value)?;
    input_script: PathBuf = resolve(value,reference)?;
    intel_depth16_as_32: bool = flag(value)?;
    keep_far_vehicles: bool = flag(value)?;
    kept_check: bool = flag(value)?;
    keys: PathBuf = resolve(value,reference)?;
    keys_mode: String = choice(value, "pad|native|both")?;
    light_lite: bool = flag(value)?;
    last_smooth: f32 = bounded(value,0.0,1.0)?;
    last_sharp: f32 = bounded(value,0.0,1.0)?;
    list_cut: u32 = value.parse()?;
    list_cut_mesh: u32 = bounded(value,1,u32::MAX)?;
    list_marks: bool = flag(value)?;
    list_times: f64 = bounded(value,0.000000000000001,1.0e15)?;
    live_skip: PathBuf = resolve(value,reference)?;
    live_tune: PathBuf = resolve(value,reference)?;
    lod_hold: f32 = detail_asked(value).context("expected a scale from 0.1 to 1")?;
    log: String = checked(value,"filter")?;
    loop_report: bool = flag(value)?;
    mesh_direct: u32 = bounded(value,1,65535)?;
    mesh_drop: bool = flag(value)?;
    mesh_edge_flags: bool = flag(value)?;
    mesh_flush: bool = flag(value)?;
    mesh_rest: String = choice(value, "tight|late|on|off|0|1")?;
    input_late: bool = flag(value)?;
    input_late_ms: u32 = bounded(value,1,60)?;
    menu_mouse: bool = flag(value)?;
    minimise_launcher: bool = flag(value)?;
    mouse: bool = flag(value)?;
    mouse_dead: f32 = deadzone(value)?;
    mouse_speed: f32 = bounded(value,0.000000000000001,1.0e15)?;
    name_objects: bool = presence(value)?;
    no_tearing: bool = flag(value)?;
    note_buffers: bool = flag(value)?;
    null_view_mb: u64 = value.parse()?;
    one_queue: bool = flag(value)?;
    pair_ms: PathBuf = resolve(value,reference)?;
    pair_ps: PathBuf = resolve(value,reference)?;
    pairs: String = checked(value,"pairs")?;
    perf_overlay: bool = flag(value)?;
    phase_csv: PathBuf = resolve(value,reference)?;
    piece_rest: u64 = value.parse()?;
    pipeline_workers: usize = bounded(value,1,24)?;
    pix: bool = presence(value)?;
    present_lines: u32 = bounded(value,720,2160)?;
    present_size: String = choice(value, "first|window|default")?;
    rain_fix: bool = flag(value)?;
    readback_once: bool = flag(value)?;
    retire_behind: u64 = bounded(value,1,2000)?;
    record: String = checked(value,"programs")?;
    record_backlog_mb: u64 = bounded(value,1,u64::MAX >> 20)?;
    record_chunk_mb: u64 = bounded(value,1,u64::MAX >> 20)?;
    record_constants: u32 = value.parse()?;
    record_copies: u32 = value.parse()?;
    record_crop: String = checked(value,"crop")?;
    record_depth: bool = flag(value)?;
    record_first: u32 = bounded(value,1,u32::MAX)?;
    record_flash: bool = flag(value)?;
    record_pool_mb: u64 = bounded(value,1,u64::MAX >> 20)?;
    record_ring_mb: u64 = bounded(value,1,u64::MAX >> 20)?;
    record_toggle_gb: u64 = bounded(value,1,17179869183)?;
    reflex: String = choice(value, "off|on|boost")?;
    render_phases: bool = flag(value)?;
    rico: bool = flag(value)?;
    rico_binds: PathBuf = resolve(value,reference)?;
    rico_listen: bool = flag(value)?;
    rico_mouse_tune: PathBuf = resolve(value,reference)?;
    rico_steer_from: u32 = bounded(value,1,100)?;
    rico_steer_ms: u32 = bounded(value,0,1000)?;
    rico_style: String = choice(value, "first|second")?;
    resolution: String = checked(value,"size")?;
    rt: bool = flag(value)?;
    rt_drop: bool = flag(value)?;
    rt_empty: bool = flag(value)?;
    rt_miss: bool = flag(value)?;
    rt_positions_mb: u64 = bounded(value,1,4095)?;
    rt_whole: bool = presence(value)?;
    sdl_path: PathBuf = resolve(value,reference)?;
    shader_loop_limit: String = checked(value,"nonzero_mask")?;
    shader_names: PathBuf = resolve(value,reference)?;
    shader_opt: String = checked(value,"mask")?;
    shader_replace: PathBuf = resolve(value,reference)?;
    shader_order: PathBuf = resolve(value,reference)?;
    room_light: f64 = bounded(value,0.0,1.0)?;
    gleam: f64 = bounded(value,0.0,1.0)?;
    shader_save: PathBuf = resolve(value,reference)?;
    sharpening: String = checked(value,"sharp")?;
    skip_empty_lists: bool = flag(value)?;
    skip_file: PathBuf = resolve(value,reference)?;
    skip_phases: String = checked(value,"phases")?;
    skip_pipelines: PathBuf = resolve(value,reference)?;
    skip_shaders: String = checked(value,"hashes")?;
    slow_flight_ms: u64 = value.parse()?;
    sound_list: PathBuf = resolve(value,reference)?;
    forms_list: PathBuf = resolve(value,reference)?;
    forms_alone: bool = flag(value)?;
    small_cull_16: bool = flag(value)?;
    sparse_zero_tile: bool = flag(value)?;
    stacks: String = checked(value,"seconds")?;
    stall_s: u64 = value.parse()?;
    screen_hz: u32 = bounded(value,60,500)?;
    steady: f64 = bounded(value,20.0,500.0)?;
    steady_beat: bool = flag(value)?;
    steady_beat_turn_ms: u32 = bounded(value,0,40)?;
    steady_beat_free: bool = flag(value)?;
    steady_lock: u32 = bounded(value,3,8)?;
    steady_three: bool = flag(value)?;
    storage_aside: bool = flag(value)?;
    stream_finer: f32 = bounded(value,0.0,1.0)?;
    streamed_final_check: bool = flag(value)?;
    subrender_workers: usize = bounded(value,5,8)?;
    sun_audit: bool = flag(value)?;
    sun_cascades: u32 = bounded(value,1,3)?;
    sun_low: bool = flag(value)?;
    surface_filter: u32 = bounded(value,2,16)?;
    target_ms: f64 = bounded(value,10.0,500.0)?;
    target_min_pct: u32 = bounded(value,50,100)?;
    texture_detail: String = checked(value,"levels")?;
    thread_looks: u32 = bounded(value,1,3600)?;
    title_memory: String = choice(value, "kept|process")?;
    tracy_fine: bool = flag(value)?;
    tracy_wait: f64 = bounded(value,0.000000000000001,1.0e15)?;
    traffic_density: f64 = bounded(value,0.0,1.5)?;
    trials: PathBuf = resolve(value,reference)?;
    trials_after: u32 = bounded(value,1,u32::MAX)?;
    slow_look: u32 = bounded(value,40,1000)?;
    trials_block: usize = bounded(value,8,256)?;
    trials_keep: bool = flag(value)?;
    trials_pairs: usize = bounded(value,1,40)?;
    upscaler: String = choice(value, "off|dlss|fsr|xess|0|1|2|3")?;
    upscaler_scale: f64 = bounded(value,0.25,1.0)?;
    view_limit: u32 = value.parse()?;
    vignette: bool = flag(value)?;
    warp: bool = flag(value)?;
    watch_picks: String = checked(value,"picks")?;
    wcheap_final_check: bool = flag(value)?;
    writers: bool = flag(value)?;
    console: String = choice(value, "series-s|series-x")?;
    crowd_density: f64 = bounded(value,0.0,1.5)?;
    card_budget: u64 = bounded(value,1,4294967295)?;
    kept_textures: u64 = bounded(value,64,65536)?;
    texture_heap_mb: u64 = bounded(value,8,1024)?;
    texture_heap_small_mb: u64 = bounded(value,1,1024)?;
    heap_free_mb: u64 = bounded(value,0,65536)?;
    give_back_mb: u64 = bounded(value,256,65536)?;
    free_memory_wanted: u64 = bounded(value,0,64)?;
    whole_blocks: u64 = bounded(value,0,16384)?;
    card_cushion_mb: u64 = bounded(value,0,16384)?;
    stream_budget: u64 = bounded(value,1,4294967295)?;
    start_arg: String = checked(value,"arg")?;
}

impl Profile {
    pub fn read(
        file: &Path,
        reference: Option<&Path>,
        picture: fn(&str, &str) -> bool,
    ) -> Result<Self> {
        let bytes = std::fs::read(file).with_context(|| format!("reading {}", file.display()))?;
        let input = std::str::from_utf8(&bytes).map_err(|e| {
            let n = 1 + bytes[..e.valid_up_to()]
                .iter()
                .filter(|&&b| b == b'\n')
                .count();
            anyhow::anyhow!("{}:{n}: invalid UTF-8", file.display())
        })?;
        Self::parse(file, input, reference, picture)
    }

    pub fn parse(
        file: &Path,
        input: &str,
        reference: Option<&Path>,
        picture: fn(&str, &str) -> bool,
    ) -> Result<Self> {
        Self::parse_lines(file, input, reference, picture, None)
    }

    /// As [`Self::read`], for a file that may be older or newer than the program: keys it does not know are left
    /// out and named. A value that is wrong still stops it.
    pub fn read_kept(
        file: &Path,
        reference: Option<&Path>,
        picture: fn(&str, &str) -> bool,
    ) -> Result<(Self, Vec<String>)> {
        let input = std::fs::read_to_string(file).with_context(|| format!("reading {}", file.display()))?;
        let mut unknown = Vec::new();
        let profile = Self::parse_lines(file, &input, reference, picture, Some(&mut unknown))?;
        Ok((profile, unknown))
    }

    /// `value` in place of what `key` has now; an empty one takes the line out.
    pub fn put(&mut self, key: &str, value: &str) -> Result<()> {
        let Some(option) = key.strip_prefix("picture.") else {
            self.clear(key)?;
            return if value.is_empty() { Ok(()) } else { self.assign(key, value, None) };
        };
        let of_another = |line: &&str| line.split_once(" = ").is_none_or(|(k, _)| k != option);
        let mut lines: String = self.picture.as_deref().unwrap_or("").lines().filter(of_another).map(|l| format!("{l}\n")).collect();
        if !value.is_empty() {
            lines.push_str(&format!("{option} = {value}\n"));
        }
        self.picture = Some(lines).filter(|l| !l.is_empty());
        Ok(())
    }

    /// Whether `key` has `value`; an empty one: whether there is no such line.
    pub fn says(&self, key: &str, value: &str) -> bool {
        if let Some(option) = key.strip_prefix("picture.") {
            let line = self.picture.as_deref().unwrap_or("").lines().find_map(|l| l.split_once(" = ").filter(|(k, _)| *k == option));
            return line.map_or("", |(_, v)| v) == value;
        }
        let mut other = Self::default();
        other.put(key, value).is_ok() && other.told(key) == self.told(key)
    }

    fn parse_lines(
        file: &Path,
        input: &str,
        reference: Option<&Path>,
        picture: fn(&str, &str) -> bool,
        mut unknown: Option<&mut Vec<String>>,
    ) -> Result<Self> {
        let mut profile = Self::default();
        let mut seen = std::collections::BTreeSet::new();
        for (idx, line) in input.trim_start_matches('\u{feff}').lines().enumerate() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let at = || format!("{}:{}", file.display(), idx + 1);
            let (key, value) = line
                .split_once('=')
                .with_context(|| format!("{}: expected key = value", at()))?;
            let (key, value) = (key.trim(), value.trim());
            ensure!(!value.contains('\0'), "{}: {key}: embedded NUL", at());
            if let Some(option) = key.strip_prefix("picture.") {
                ensure!(seen.insert(option), "{}: {key}: duplicate key", at());
                ensure!(
                    picture(option, value),
                    "{}: {key}: unknown picture choice or invalid value",
                    at()
                );
                let text = profile.picture.get_or_insert_with(String::new);
                text.push_str(&format!("{option} = {value}\n"));
            } else if !Self::knows(key)
                && let Some(unknown) = unknown.as_deref_mut()
            {
                unknown.push(format!("{}: {key} is not a setting of this version and was left out", at()));
            } else {
                profile
                    .assign(key, value, reference)
                    .map_err(|e| anyhow::anyhow!("{}: {key}: {e}", at()))?;
            }
        }
        Ok(profile)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keyboard_steering_is_opt_in_and_accepts_a_time_in_milliseconds() {
        assert_eq!(Profile::default().rico_steer_ms, None);
        for ms in [0, 340, 1000] {
            let config = format!("rico_steer_ms = {ms}");
            let p = Profile::parse(Path::new("test"), &config, None, |_, _| false).unwrap();
            assert_eq!(p.rico_steer_ms, Some(ms));
        }
    }

    #[test]
    fn the_screen_s_refresh_the_cap_and_the_first_bite_of_a_steering_key_are_settings() {
        let config = "screen_hz = 120\nfps_cap = 20\nrico_steer_from = 50";
        let p = Profile::parse(Path::new("test"), config, None, |_, _| false).unwrap();
        assert_eq!((p.screen_hz, p.fps_cap, p.rico_steer_from), (Some(120), Some(20), Some(50)));
        let p = Profile::parse(Path::new("test"), "steady_beat_free = 1", None, |_, _| false).unwrap();
        assert_eq!((p.steady_beat_free, Profile::default().steady_beat_free), (Some(true), None));
        for bad in ["screen_hz = 30", "fps_cap = 9", "rico_steer_from = 0", "steady_beat_free = often"] {
            assert!(Profile::parse(Path::new("test"), bad, None, |_, _| false).is_err(), "{bad}");
        }
    }

    #[test]
    fn every_kind_of_record_can_be_left_unchecked_and_frames_locked() {
        let config = "indirect_clamp_skip = all\nsteady_lock = 4\nlist_cut = 2048";
        let p = Profile::parse(Path::new("test"), config, None, |_, _| false).unwrap();
        assert_eq!((p.indirect_clamp_skip.as_deref(), p.steady_lock, p.list_cut), (Some("all"), Some(4), Some(2048)));
        assert!(Profile::parse(Path::new("test"), "indirect_clamp_skip = every", None, |_, _| false).is_err());
        let config = "list_marks = 1\nflags_on = join, long_lists";
        let p = Profile::parse(Path::new("test"), config, None, |_, _| false).unwrap();
        assert_eq!((p.list_marks, p.flags_on.as_deref()), (Some(true), Some("join, long_lists")));
    }

    #[test]
    fn the_visibility_floor_is_optional_and_cannot_weaken_the_original_minimum() {
        assert_eq!(Profile::default().target_min_pct, None);
        for pct in [50, 88, 100] {
            let config = format!("target_ms = 120\ntarget_min_pct = {pct}");
            let p = Profile::parse(Path::new("test"), &config, None, |_, _| false).unwrap();
            assert_eq!(p.target_min_pct, Some(pct));
        }
    }

    #[test]
    fn bad_profiles_name_the_source_line_and_reason() {
        for line in [
            "mystery = on", "waits = auto",
            "steady = 19",
            "target_ms = NaN",
            "target_min_pct = 49",
            "target_min_pct = 101",
            "fog = 20,20",
            "far_drop = 5:80",
            "far_plants = 30,3",
            "far_plants = 30,3,-1",
            "far_view = 4:48,300:8000",
            "far_view = 4:48,300:8000,8000:1500",
            "far_view = 0:48,300:8000,1500:6000",
            "far_view = 4:48,300:8000,1500:6000,1:2,1:2,1:2",
            "far_whole = 4:48,300:8000",
            "mouse = yes",
            "mouse_dead = 0.9",
            "mouse_speed = inf",
            "skip_phases = 2-1",
            "half_phases = 25-24", "trials_pairs = 0", "trials_pairs = 41",
            "trials_block = 7", "trials_block = 257", "arc_timers = off", "arc_twins_when = off",
            "far_drop_when = off", "indirect_gather = off",
            "arc_detail_phase = 256", "arc_detail_phase = 1,,67", "arc_detail_phase = 1,all",
            "arc_detail_phase = -1", "arc_detail_phase = 15,256", "arc_detail_phase = 1,",
            "edge_smooth = -0.1",
            "edge_smooth = 1.1",
            "edge_smooth = nan",
            "fsr_restart_ms = 0",
            "fsr_restart_ms = 60001",
            "rico_steer_ms = -1",
            "rico_steer_ms = 1001",
            "skip_shaders = 123",
            "record_crop = 0,0,2,1",
            "capture_frames = 1,,3",
            "compile_guard",
            "cache_dir =",
            "picture.missing = 5",
            "private_heap = 0",
            "mesh_direct = 65536",
            "frame_rate = 0",
            "skip_file = @reference\\file",
            "steady = 60\nsteady = 40",
        ] {
            let input = format!("# test\n\n{line}");
            let error = Profile::parse(Path::new("sample"), &input, None, |_, _| false)
                .unwrap_err()
                .to_string();
            let row = if line.contains('\n') { 4 } else { 3 };
            assert!(
                error.starts_with(&format!("sample:{row}: ")) && error.len() > 14,
                "{error}"
            );
        }
    }

    #[test]
    fn a_kept_file_may_hold_keys_of_another_version_but_no_wrong_value() {
        let file = std::env::temp_dir().join(format!("geneva-kept-{}.ini", std::process::id()));
        std::fs::write(&file, "steady_beat_free = 1\na_key_of_old = 7\n").unwrap();
        let (p, unknown) = Profile::read_kept(&file, None, |_, _| true).unwrap();
        assert_eq!(p.steady_beat_free, Some(true));
        assert_eq!(unknown.len(), 1);
        assert!(unknown[0].contains(":2: a_key_of_old"), "{}", unknown[0]);
        assert!(Profile::read(&file, None, |_, _| true).is_err());
        std::fs::write(&file, "steady_beat_free = maybe\n").unwrap();
        assert!(Profile::read_kept(&file, None, |_, _| true).is_err());
        std::fs::remove_file(&file).unwrap();
    }

    #[test]
    fn the_sound_list_is_a_file_and_off_when_not_set() {
        assert_eq!(Profile::default().sound_list, None);
        let p = Profile::parse(Path::new("test"), "sound_list = D:/lists/draws.txt", None, |_, _| false).unwrap();
        assert_eq!(p.sound_list, Some(PathBuf::from("D:/lists/draws.txt")));
        assert!(Profile::parse(Path::new("test"), "sound_list =", None, |_, _| false).is_err());
    }

    #[test]
    fn the_rain_cure_is_off_unless_set() {
        assert_eq!(Profile::default().rain_fix, None);
        for (text, on) in [("rain_fix = 1", true), ("rain_fix = 0", false)] {
            assert_eq!(Profile::parse(Path::new("test"), text, None, |_, _| false).unwrap().rain_fix, Some(on));
        }
    }

    #[test]
    fn fsr_restart_is_opt_in_and_uses_milliseconds() {
        assert_eq!(Profile::default().fsr_restart_ms, None);
        let p = Profile::parse(Path::new("test"), "fsr_restart_ms = 250", None, |_, _| false).unwrap();
        assert_eq!(p.fsr_restart_ms, Some(250));
    }

    #[test]
    fn phase_detail_is_optional_and_accepts_the_whole_phase_number() {
        assert_eq!(Profile::default().arc_detail_phase, None);
        let p = Profile::parse(Path::new("test"), "arc_detail_phase = 81", None, |_, _| false).unwrap();
        assert_eq!(p.arc_detail_phase, Some([0, 1 << 17, 0, 0]));
        for (arg, expected) in [
            ("1, 15,67,255,1", [32770, 8, 0, 1u64 << 63]),
            ("all", [u64::MAX; 4]),
            ("0,63,64,128,192", [(1u64 << 63) | 1, 1, 1, 1]),
        ] {
            let config = format!("arc_detail_phase = {arg}");
            let p = Profile::parse(Path::new("test"), &config, None, |_, _| false).unwrap();
            assert_eq!(p.arc_detail_phase, Some(expected));
        }
    }

    #[test]
    fn presence_and_adaptive_defaults_are_distinct() {
        let default = Profile::default();
        assert!(default.alias_share.is_none() && default.d3d12_dred.is_none());
        let p = Profile::parse(
            Path::new("test"),
            "alias_share = 0\nd3d12_dred =\nshader_opt = 0x10\n",
            None,
            |_, _| false,
        )
        .unwrap();
        assert_eq!(p.alias_share, Some(false));
        assert_eq!(p.d3d12_dred, Some(true));
        assert_eq!(p.shader_opt.as_deref(), Some("0x10"));
    }
}
