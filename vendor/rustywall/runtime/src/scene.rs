//! Scene wallpaper session: one wgpu swapchain per scene output host window,
//! rendered by frame-rust's `frame-render` crate (vendor/frame-rust/render,
//! MIT OR Apache-2.0). Cursor scripts, audio-reactive shaders, media
//! listeners, scene sound layers and user property overrides ride the
//! frame-rust APIs directly.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::num::NonZeroIsize;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use frame_audio::{SceneSoundPlayer, SmtcMediaMonitor, WasapiLoopbackCapture};
use frame_render::{
    GpuContext, GpuContextConfig, PreparedScene, RenderError, SceneAssetSource,
    SceneMonitorSurface, SceneQualityConfig, SceneRenderer, ShaderWallpaper,
};
use rustywall_core::config::{is_shader_path, Config};
use rustywall_core::{Error, Result};
use raw_window_handle::{
    DisplayHandle, HandleError, HasDisplayHandle, HasWindowHandle, RawDisplayHandle,
    RawWindowHandle, Win32WindowHandle, WindowHandle, WindowsDisplayHandle,
};

use crate::controller::Target;

/// The engine's DesktopHost HWND, in the shape `frame-render` wants.
struct HostWindow(NonZeroIsize);

impl HasWindowHandle for HostWindow {
    fn window_handle(&self) -> std::result::Result<WindowHandle<'_>, HandleError> {
        Ok(unsafe {
            WindowHandle::borrow_raw(RawWindowHandle::Win32(Win32WindowHandle::new(self.0)))
        })
    }
}

impl HasDisplayHandle for HostWindow {
    fn display_handle(&self) -> std::result::Result<DisplayHandle<'_>, HandleError> {
        Ok(unsafe {
            DisplayHandle::borrow_raw(RawDisplayHandle::Windows(WindowsDisplayHandle::new()))
        })
    }
}

struct SurfaceSlot {
    monitor: String,
    surface: SceneMonitorSurface,
    renderer: usize,
    /// Monitor rectangle in virtual desktop pixels (left, top, right, bottom).
    bounds: (i32, i32, i32, i32),
    /// Hidden behind other windows: nothing is painted on it.
    covered: bool,
}

enum LoadedPayload {
    Scene(PreparedScene),
    Shader(ShaderWallpaper),
}

struct LoadCompletion {
    generation: u64,
    slot: usize,
    result: Result<LoadedPayload>,
}

struct PendingLoad {
    generation: u64,
    cancel: Arc<AtomicBool>,
}

/// Outcome of draining completed background scene loads on the main thread.
#[derive(Default)]
pub(crate) struct SceneLoadPoll {
    /// Monitor device names whose bound renderer just became ready and painted frame 1.
    pub(crate) ready_monitors: Vec<String>,
    /// First non-cancelled load error encountered, if any.
    pub(crate) error: Option<String>,
    /// True once at least one load finished and no further loads remain in flight.
    pub(crate) settled: bool,
}

fn wake_runtime_loop(wake_hwnd: isize) {
    if wake_hwnd == 0 {
        return;
    }
    unsafe {
        let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
            Some(windows::Win32::Foundation::HWND(wake_hwnd as *mut _)),
            crate::controller::INBOX_WAKE_MESSAGE,
            windows::Win32::Foundation::WPARAM(0),
            windows::Win32::Foundation::LPARAM(0),
        );
    }
}

/// True when the window under `(x, y)` is the desktop shell or one of our own
/// wallpaper host windows (the scene cursor scripts only react over the
/// desktop, not while another app's window covers it).
fn over_desktop(x: i32, y: i32) -> bool {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::UI::WindowsAndMessaging::{GetClassNameW, WindowFromPoint};
    let hwnd = unsafe { WindowFromPoint(POINT { x, y }) };
    if hwnd.0.is_null() {
        return false;
    }
    let mut buffer = [0u16; 128];
    let length = unsafe { GetClassNameW(hwnd, &mut buffer) };
    if length <= 0 {
        return false;
    }
    let class = String::from_utf16_lossy(&buffer[..length as usize]);
    matches!(
        class.as_str(),
        "WorkerW"
            | "Progman"
            | "SysListView32"
            | "SHELLDLL_DefView"
            | "QuietWallProductionHost"
    )
}

/// What paints a monitor: a Wallpaper Engine scene or a single shader file.
enum Painter {
    Scene(Box<SceneRenderer>),
    Shader(ShaderWallpaper),
}

impl Painter {
    fn is_static(&self) -> bool {
        match self {
            Self::Scene(scene) => scene.is_strictly_static(),
            Self::Shader(shader) => shader.is_static(),
        }
    }

    fn is_idle_parkable(&self) -> bool {
        match self {
            Self::Scene(scene) => scene.is_idle_parkable(),
            Self::Shader(shader) => shader.is_static(),
        }
    }

    fn needs_cursor_tracking(&self) -> bool {
        match self {
            Self::Scene(scene) => scene.needs_cursor_tracking(),
            Self::Shader(shader) => shader.uses_mouse(),
        }
    }

    fn uses_audio(&self) -> bool {
        match self {
            Self::Scene(scene) => scene.uses_audio(),
            Self::Shader(shader) => shader.uses_sound(),
        }
    }
}

fn scenes(painters: &[Option<Painter>]) -> impl Iterator<Item = &SceneRenderer> {
    painters.iter().filter_map(|painter| match painter {
        Some(Painter::Scene(scene)) => Some(&**scene),
        _ => None,
    })
}

pub(crate) fn canonical_scene_key(path: &Path) -> String {
    std::fs::canonicalize(path)
        .unwrap_or_else(|_| path.to_path_buf())
        .to_string_lossy()
        .into_owned()
}

pub(crate) fn shader_error(error: RenderError) -> Error {
    Error::new(match error {
        RenderError::ShaderCompile(problem) => format!("Shader: {problem}"),
        other => format!("Shader: {other}"),
    })
}

/// Refuses a shader file that cannot be shown, before the current wallpaper is touched. A
/// downloaded file may crash the translation, fill the memory or hang the graphics card, so it is
/// first drawn small in a process of its own.
pub(crate) fn check_shader(path: &std::path::Path) -> Result<()> {
    /// The files of shaders that work, as they were then.
    static WORKING: Mutex<Vec<Vec<(PathBuf, SystemTime)>>> = Mutex::new(Vec::new());
    if !is_shader_path(&path.to_string_lossy()) {
        return Ok(());
    }
    let stamp = |file: PathBuf| {
        let changed = file.metadata().and_then(|about| about.modified());
        (file, changed.unwrap_or(SystemTime::UNIX_EPOCH))
    };
    let files: Vec<_> = ShaderWallpaper::files(path).into_iter().map(stamp).collect();
    if WORKING.lock().unwrap().contains(&files) {
        return Ok(());
    }
    let tried = std::env::current_exe().and_then(|engine| {
        rustywall_win::process::run_limited(
            std::process::Command::new(engine).arg("--shader-preview").arg(path),
            Duration::from_secs(10),
            2 << 30,
        )
    });
    match tried {
        Ok((status, _)) if status.success() => {
            let mut working = WORKING.lock().unwrap();
            // An edited shader replaces its old self.
            working.retain(|known| known[0].0 != files[0].0);
            working.push(files);
            Ok(())
        }
        Ok((status, text)) => Err(Error::new(match text.lines().last() {
            // The engine's own words, see `main`.
            Some(line) if status.code() == Some(2) => line.trim_start_matches("RustyWallpaper: "),
            _ => "Shader: it is too complex for the engine",
        })),
        Err(error) if error.kind() == std::io::ErrorKind::TimedOut => {
            Err(Error::new("Shader: it takes too long to draw"))
        }
        Err(error) => Err(Error::new(format!("Shader: it could not be tried out: {error}"))),
    }
}

/// Shadertoy's `iDate`: year, month (from 0), day, seconds since midnight.
fn shader_date() -> [f32; 4] {
    let now = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    let seconds = f32::from(now.wHour) * 3600.0
        + f32::from(now.wMinute) * 60.0
        + f32::from(now.wSecond)
        + f32::from(now.wMilliseconds) / 1000.0;
    [f32::from(now.wYear), f32::from(now.wMonth) - 1.0, f32::from(now.wDay), seconds]
}

/// Field order matters: surfaces and renderers drop before the GPU context.
pub(crate) struct SceneSession {
    surfaces: Vec<SurfaceSlot>,
    renderers: Vec<Option<Painter>>,
    pending_loads: Vec<Option<PendingLoad>>,
    slot_sound_specs: Vec<Vec<frame_audio::SoundLayerSpec>>,
    sound: Option<SceneSoundPlayer>,
    audio: Option<WasapiLoopbackCapture>,
    media: Option<SmtcMediaMonitor>,
    gpu: Arc<GpuContext>,
    load_serial: Arc<Mutex<()>>,
    load_tx: mpsc::Sender<LoadCompletion>,
    load_rx: mpsc::Receiver<LoadCompletion>,
    load_gen: u64,
    wake_hwnd: isize,
    format: wgpu::TextureFormat,
    paths: Vec<PathBuf>,
    path_keys: Vec<String>,
    viewports: Vec<(u32, u32)>,
    shader_sizes: Vec<Vec<(u32, u32)>>,
    overrides_by_path: BTreeMap<String, BTreeMap<String, serde_json::Value>>,
    options_by_path: BTreeMap<String, BTreeMap<String, serde_json::Value>>,
    quality: SceneQualityConfig,
    media_rev: u64,
    period: Duration,
    /// Seconds shown so far. An `f32` would stand still after a week.
    elapsed: f64,
    last_frame: Instant,
    /// When the next frame is due. Advances by whole periods, so a late wake-up does not
    /// lower the frame rate.
    next_due: Instant,
    /// Nothing runs: the policy paused the session or every monitor is covered.
    paused: bool,
    policy_paused: bool,
    muted: bool,
    volume: f32,
    /// Cursor position: (surface index, normalized x, normalized y).
    cursor: Option<(usize, f32, f32)>,
    cursor_over_desktop: bool,
    button_down: bool,
    /// A strictly static scene (no scripts, animations, cursor or audio reactivity;
    /// `SceneRenderer::is_strictly_static`) has been painted and the session is now
    /// parked: it presents nothing until something it shows changes.
    still_painted: bool,
    /// Input-driven scene (e.g. parallax-only) parked at 0 FPS after cursor inactivity.
    idle_parked: bool,
    last_input_at: Instant,
    /// Frames `present()` has advanced. Counts a paint that settles straight
    /// back into the park so the runtime can refresh coverage once after it.
    paints: Cell<u64>,
}

impl Drop for SceneSession {
    fn drop(&mut self) {
        for pending in self.pending_loads.iter().flatten() {
            pending.cancel.store(true, Ordering::Release);
        }
    }
}

/// How often a parked still scene wakes to look for a change (cursor, settings,
/// monitor) against the frame period: the same half second frame-tools' runner
/// waits between events when it parks.
const STILL_POLL: Duration = Duration::from_millis(500);

/// What the runtime's coverage classifier should do on this pass while a
/// still scene may be parked. A frame already on screen cannot be paused or
/// repainted by other windows, so while the scene stays parked the classifier
/// and its deadlines rest; each paint or unpark earns one fresh look.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SceneRestStep {
    /// The scene is not parked: coverage runs as usual.
    Run,
    /// The scene painted or left the park: invalidate and look at the windows once.
    LookAgain,
    /// The scene is parked and has not painted: stop the classifier and its deadlines.
    Rest,
}

/// Remembers whether coverage is resting with the parked scene and which paint it saw.
#[derive(Debug, Default)]
pub(crate) struct SceneRest {
    resting: bool,
    paints: u64,
}

impl SceneRest {
    pub(crate) fn resting(&self) -> bool {
        self.resting
    }

    /// Forgets the parked state (a scene session was dropped or replaced).
    pub(crate) fn reset(&mut self) {
        self.resting = false;
        self.paints = 0;
    }

    pub(crate) fn step(&mut self, parked: bool, paints: u64) -> SceneRestStep {
        if !parked {
            let waking = self.resting;
            self.resting = false;
            self.paints = paints;
            return if waking { SceneRestStep::LookAgain } else { SceneRestStep::Run };
        }
        if paints != self.paints {
            let waking = self.resting;
            self.paints = paints;
            self.resting = false;
            return if waking { SceneRestStep::LookAgain } else { SceneRestStep::Run };
        }
        if !self.resting {
            self.resting = true;
            return SceneRestStep::Rest;
        }
        SceneRestStep::Rest
    }
}

/// The frame after the one due at `due` and painted at `now`: one period later, or a period
/// from `now` when painting fell a whole period behind (a pause, a stall, a parked scene).
fn next_due(due: Instant, now: Instant, period: Duration) -> Instant {
    let next = due + period;
    if next > now {
        next
    } else {
        now + period
    }
}

/// Indices of the surfaces one renderer paints this frame: its visible monitors only, the
/// monitor holding the cursor first when that monitor is visible, then the rest in order.
/// Empty when every monitor of the renderer is covered.
fn visible_outputs<'a>(
    count: usize,
    cursor: Option<usize>,
    renderer: usize,
    renderer_of: impl Fn(usize) -> usize + 'a,
    covered: impl Fn(usize) -> bool + 'a,
) -> impl Iterator<Item = usize> + 'a {
    let visible =
        move |index: usize| index < count && renderer_of(index) == renderer && !covered(index);
    let lead = cursor.filter(|index| *index < count && visible(*index));
    lead.into_iter()
        .chain((0..count).filter(move |index| Some(*index) != lead && visible(*index)))
}

fn prepare_payload_bg(
    gpu: &GpuContext,
    path: &std::path::Path,
    format: wgpu::TextureFormat,
    viewport: (u32, u32),
    shader_sizes: &[(u32, u32)],
    overrides: &BTreeMap<String, serde_json::Value>,
    scene_options: &BTreeMap<String, serde_json::Value>,
    quality: SceneQualityConfig,
    cancel: &AtomicBool,
) -> Result<LoadedPayload> {
    if cancel.load(Ordering::Acquire) {
        return Err(Error::new("scene load cancelled"));
    }
    if is_shader_path(&path.to_string_lossy()) {
        check_shader(path)?;
        if cancel.load(Ordering::Acquire) {
            return Err(Error::new("scene load cancelled"));
        }
        let shader = ShaderWallpaper::load(gpu, path, format).map_err(shader_error)?;
        for &(w, h) in shader_sizes {
            shader.prepare(gpu, w, h).map_err(shader_error)?;
        }
        return Ok(LoadedPayload::Shader(shader));
    }
    let assets = SceneAssetSource::open(path, None)
        .map_err(|e| Error::new(format!("scene wallpaper: {e}")))?
        .with_user_property_overrides(overrides.clone())
        .with_scene_option_overrides(scene_options.clone());
    SceneRenderer::prepare_for_viewport_with_quality(gpu, assets, Some(viewport), quality, cancel)
        .map(LoadedPayload::Scene)
        .map_err(|e| Error::new(format!("scene wallpaper: {e}")))
}

fn target_size(target: &Target) -> (u32, u32) {
    let bounds = target.mapping.bounds;
    (
        (bounds.right - bounds.left).max(1) as u32,
        (bounds.bottom - bounds.top).max(1) as u32,
    )
}

fn target_bounds(target: &Target) -> (i32, i32, i32, i32) {
    let bounds = target.mapping.bounds;
    (bounds.left, bounds.top, bounds.right, bounds.bottom)
}

fn effective_scene_fps(config: &Config, scene_targets: &[&Target], adaptive_cap: u32) -> u32 {
    let target_fps = scene_targets
        .iter()
        .map(|t| t.assignment.settings.fps_cap)
        .filter(|&cap| cap > 0)
        .max()
        .unwrap_or(config.settings.fps_cap);
    match (target_fps, adaptive_cap) {
        (a, b) if a > 0 && b > 0 => a.min(b),
        (a, _) if a > 0 => a,
        (_, b) if b > 0 => b,
        _ => 30,
    }
}

fn build_slot_layout(
    scene_targets: &[&Target],
) -> (Vec<PathBuf>, Vec<String>, Vec<(u32, u32)>, Vec<Vec<(u32, u32)>>, Vec<usize>) {
    let mut paths: Vec<PathBuf> = Vec::new();
    let mut path_keys: Vec<String> = Vec::new();
    let mut viewports: Vec<(u32, u32)> = Vec::new();
    let mut shader_sizes: Vec<Vec<(u32, u32)>> = Vec::new();
    let mut surface_renderer_idx: Vec<usize> = Vec::with_capacity(scene_targets.len());
    for target in scene_targets {
        let path = PathBuf::from(&target.assignment.path);
        let key = canonical_scene_key(&path);
        let (tw, th) = target_size(target);
        if let Some(pos) = path_keys.iter().position(|k| k == &key) {
            viewports[pos].0 = viewports[pos].0.max(tw);
            viewports[pos].1 = viewports[pos].1.max(th);
            if !shader_sizes[pos].contains(&(tw, th)) {
                shader_sizes[pos].push((tw, th));
            }
            surface_renderer_idx.push(pos);
        } else {
            let pos = paths.len();
            path_keys.push(key);
            paths.push(path);
            viewports.push((tw, th));
            shader_sizes.push(vec![(tw, th)]);
            surface_renderer_idx.push(pos);
        }
    }
    (paths, path_keys, viewports, shader_sizes, surface_renderer_idx)
}

impl SceneSession {
    pub(crate) fn start(
        config: &Config,
        targets: &[Target],
        overrides_by_path: &BTreeMap<String, BTreeMap<String, serde_json::Value>>,
        options_by_path: &BTreeMap<String, BTreeMap<String, serde_json::Value>>,
        render_scale_pct: u32,
        effective_fps_cap: u32,
        wake_hwnd: isize,
    ) -> Result<Self> {
        let scene_targets: Vec<&Target> = targets
            .iter()
            .filter(|t| t.dynamic && t.kind == "scene")
            .collect();
        let Some(first) = scene_targets.first().copied() else {
            return Err(Error::new("scene wallpaper: no output host"));
        };
        let fps = effective_scene_fps(config, &scene_targets, effective_fps_cap);
        let window_of = |target: &Target| -> Result<HostWindow> {
            NonZeroIsize::new(target.host.window().0 as isize)
                .map(HostWindow)
                .ok_or_else(|| Error::new("scene wallpaper: output host window is missing"))
        };
        let gpu_config = GpuContextConfig::default();
        let instance = GpuContext::create_instance(gpu_config);
        let first_window = window_of(first)?;
        let first_surface =
            unsafe { GpuContext::create_surface_for_window(&instance, &first_window) }
                .map_err(|e| Error::new(format!("scene wallpaper: {e}")))?;
        let mut surface_handles = Vec::new();
        for target in scene_targets.iter().skip(1) {
            let window = window_of(target)?;
            let surface = unsafe { GpuContext::create_surface_for_window(&instance, &window) }
                .map_err(|e| Error::new(format!("scene wallpaper: {e}")))?;
            surface_handles.push((surface, target_size(target)));
        }
        // All surfaces are created from the same instance before the GPU
        // context takes ownership of it.
        let gpu = Arc::new(
            GpuContext::new(instance, Some(&first_surface), gpu_config)
                .map_err(|e| Error::new(format!("scene wallpaper: {e}")))?,
        );
        let (first_w, first_h) = target_size(first);
        let first_monitor = SceneMonitorSurface::new(&gpu, first_surface, first_w, first_h)
            .map_err(|e| Error::new(format!("scene wallpaper: {e}")))?;
        let format = first_monitor.format();
        let mut pending = Vec::new();
        for (surface, (w, h)) in surface_handles {
            pending.push((surface, w, h));
        }
        let (paths, path_keys, viewports, shader_sizes, surface_renderer_idx) =
            build_slot_layout(&scene_targets);
        let mut quality = SceneQualityConfig::default();
        if render_scale_pct > 0 && render_scale_pct <= 100 {
            quality.render_scale_percent = render_scale_pct.clamp(50, 100) as u8;
        }
        let mut surfaces = vec![SurfaceSlot {
            monitor: first.mapping.monitor.clone(),
            surface: first_monitor,
            renderer: surface_renderer_idx[0],
            bounds: target_bounds(first),
            covered: false,
        }];
        for (index, (surface, w, h)) in pending.into_iter().enumerate() {
            let monitor = SceneMonitorSurface::new(&gpu, surface, w, h)
                .map_err(|e| Error::new(format!("scene wallpaper: {e}")))?;
            let target = scene_targets[index + 1];
            surfaces.push(SurfaceSlot {
                monitor: target.mapping.monitor.clone(),
                surface: monitor,
                renderer: surface_renderer_idx[index + 1],
                bounds: target_bounds(target),
                covered: false,
            });
        }
        let volume = (config.settings.audio.volume as f32 / 100.0).clamp(0.0, 1.0);
        let muted = config.settings.audio.muted;
        let slot_count = paths.len();
        let (load_tx, load_rx) = mpsc::channel();
        let mut session = Self {
            surfaces,
            renderers: (0..slot_count).map(|_| None).collect(),
            pending_loads: (0..slot_count).map(|_| None).collect(),
            slot_sound_specs: vec![Vec::new(); slot_count],
            sound: None,
            audio: None,
            media: None,
            gpu,
            load_serial: Arc::new(Mutex::new(())),
            load_tx,
            load_rx,
            load_gen: 0,
            wake_hwnd,
            format,
            paths,
            path_keys,
            viewports,
            shader_sizes,
            overrides_by_path: overrides_by_path.clone(),
            options_by_path: options_by_path.clone(),
            quality,
            media_rev: 0,
            period: Duration::from_micros(1_000_000 / u64::from(fps.max(1))),
            elapsed: 0.0,
            last_frame: Instant::now(),
            next_due: Instant::now(),
            paused: false,
            policy_paused: false,
            muted,
            volume,
            cursor: None,
            cursor_over_desktop: false,
            button_down: false,
            still_painted: false,
            idle_parked: false,
            last_input_at: Instant::now(),
            paints: Cell::new(0),
        };
        // Launch off-thread scene preparation for each unique scene path so the IPC/message
        // loop stays responsive while .pkg decompression, texture resizing, and GPU uploads run.
        for idx in 0..slot_count {
            session.spawn_load(idx);
        }
        Ok(session)
    }

    /// True while any scene slot is being prepared on a background loader thread.
    pub(crate) fn is_loading(&self) -> bool {
        self.pending_loads.iter().any(Option::is_some)
    }

    /// True once at least one scene renderer is loaded and ready to paint.
    pub(crate) fn has_any_renderer(&self) -> bool {
        self.renderers.iter().any(Option::is_some)
    }

    /// Spawns a background preparation job for `slot`, cancelling any older in-flight load
    /// for that slot and releasing the previous renderer first to avoid 2x peak VRAM/commit.
    fn spawn_load(&mut self, slot: usize) {
        if slot >= self.paths.len() {
            return;
        }
        if let Some(old) = self.pending_loads[slot].take() {
            old.cancel.store(true, Ordering::Release);
        }
        if self.renderers[slot].take().is_some() {
            self.gpu.wait_idle();
        }
        let had_sound = !self.slot_sound_specs[slot].is_empty();
        self.slot_sound_specs[slot].clear();
        if had_sound {
            self.refresh_auxiliary_monitors(true);
        }
        self.load_gen = self.load_gen.wrapping_add(1);
        let generation = self.load_gen;
        let cancel = Arc::new(AtomicBool::new(false));
        self.pending_loads[slot] = Some(PendingLoad {
            generation,
            cancel: Arc::clone(&cancel),
        });
        let gpu = Arc::clone(&self.gpu);
        let serial = Arc::clone(&self.load_serial);
        let tx = self.load_tx.clone();
        let wake_hwnd = self.wake_hwnd;
        let path = self.paths[slot].clone();
        let key = self.path_keys[slot].clone();
        let viewport = self.viewports[slot];
        let shader_sizes = self.shader_sizes[slot].clone();
        let overrides = self
            .overrides_by_path
            .get(&key)
            .cloned()
            .unwrap_or_default();
        let scene_options = self.options_by_path.get(&key).cloned().unwrap_or_default();
        let quality = self.quality;
        let format = self.format;

        let spawned = std::thread::Builder::new()
            .name("rw-scene-load".into())
            .spawn(move || {
                // Serialize multi-monitor scene preparations so peak CPU RAM stays bounded
                // to one scene's texture decode at a time while delivering each monitor as
                // soon as its own scene finishes.
                let _guard = serial.lock().unwrap_or_else(|e| e.into_inner());
                if cancel.load(Ordering::Acquire) {
                    return;
                }
                let result = prepare_payload_bg(
                    &gpu,
                    &path,
                    format,
                    viewport,
                    &shader_sizes,
                    &overrides,
                    &scene_options,
                    quality,
                    &cancel,
                );
                if cancel.load(Ordering::Acquire) {
                    return;
                }
                let _ = tx.send(LoadCompletion {
                    generation,
                    slot,
                    result,
                });
                wake_runtime_loop(wake_hwnd);
            });
        if let Err(err) = spawned {
            self.pending_loads[slot] = None;
            let _ = self.load_tx.send(LoadCompletion {
                generation,
                slot,
                result: Err(Error::new(format!("scene loader thread: {err}"))),
            });
            wake_runtime_loop(wake_hwnd);
        }
    }

    /// Drains completed off-thread scene loads, performs fast main-thread pipeline/script
    /// finalization, paints frame 1, and reports newly ready monitors.
    pub(crate) fn poll_loaded(&mut self) -> SceneLoadPoll {
        let mut out = SceneLoadPoll::default();
        let mut installed_any = false;
        let mut finished_any = false;
        let mut sound_changed = false;
        while let Ok(msg) = self.load_rx.try_recv() {
            let expected_gen = self
                .pending_loads
                .get(msg.slot)
                .and_then(|p| p.as_ref())
                .map(|p| p.generation);
            if expected_gen != Some(msg.generation) {
                continue;
            }
            self.pending_loads[msg.slot] = None;
            finished_any = true;
            match msg.result {
                Ok(LoadedPayload::Scene(prepared)) => {
                    match SceneRenderer::finish_prepared(&self.gpu, prepared, self.format) {
                        Ok(mut scene) => {
                            scene.run_script_gc();
                            let specs = scene.take_sound_specs();
                            if !specs.is_empty() || !self.slot_sound_specs[msg.slot].is_empty() {
                                sound_changed = true;
                            }
                            self.slot_sound_specs[msg.slot] = specs;
                            self.renderers[msg.slot] = Some(Painter::Scene(Box::new(scene)));
                            installed_any = true;
                            for s in &self.surfaces {
                                if s.renderer == msg.slot {
                                    out.ready_monitors.push(s.monitor.clone());
                                }
                            }
                        }
                        Err(err) => {
                            if out.error.is_none() {
                                out.error = Some(format!("scene wallpaper: {err}"));
                            }
                        }
                    }
                }
                Ok(LoadedPayload::Shader(shader)) => {
                    if !self.slot_sound_specs[msg.slot].is_empty() {
                        self.slot_sound_specs[msg.slot].clear();
                        sound_changed = true;
                    }
                    self.renderers[msg.slot] = Some(Painter::Shader(shader));
                    installed_any = true;
                    for s in &self.surfaces {
                        if s.renderer == msg.slot {
                            out.ready_monitors.push(s.monitor.clone());
                        }
                    }
                }
                Err(err) => {
                    if out.error.is_none() {
                        out.error = Some(err.message().to_string());
                    }
                }
            }
        }
        if installed_any {
            self.refresh_auxiliary_monitors(sound_changed);
            self.last_frame = Instant::now();
            self.next_due = Instant::now();
            self.still_painted = false;
            self.idle_parked = false;
            self.last_input_at = Instant::now();
            self.present();
            self.settle_if_still();
        }
        if finished_any && !self.is_loading() {
            out.settled = true;
            // Hand back temporary load pages once all active scenes have finished loading.
            rustywall_win::process::trim_working_set();
        }
        out
    }

    fn refresh_auxiliary_monitors(&mut self, sound_changed: bool) {
        if sound_changed {
            let all_specs: Vec<frame_audio::SoundLayerSpec> = self
                .slot_sound_specs
                .iter()
                .flatten()
                .cloned()
                .collect();
            self.sound = (!all_specs.is_empty()).then(|| {
                SceneSoundPlayer::start(all_specs, self.volume, self.muted || self.paused)
            });
        }
        if self.renderers.iter().flatten().any(Painter::uses_audio) {
            if self.audio.is_none() {
                self.audio = Some(WasapiLoopbackCapture::start());
            }
        } else if !self.is_loading() {
            self.audio = None;
        }
        if scenes(&self.renderers).any(SceneRenderer::uses_media) {
            if self.media.is_none() {
                self.media = Some(SmtcMediaMonitor::start());
                self.media_rev = 0;
            }
        } else if !self.is_loading() {
            self.media = None;
        }
    }

    /// Incrementally reconciles per-monitor scene assignments against the live session.
    /// Monitors whose scene path, viewport, overrides, options, and render scale are unchanged
    /// keep their live renderer with zero reload or visual interruption; only changed scenes
    /// are loaded asynchronously in the background. Returns `false` if the surface set itself
    /// changed and a full session start is required.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn sync_assignments(
        &mut self,
        config: &Config,
        targets: &[Target],
        overrides_by_path: &BTreeMap<String, BTreeMap<String, serde_json::Value>>,
        options_by_path: &BTreeMap<String, BTreeMap<String, serde_json::Value>>,
        render_scale_pct: u32,
        effective_fps_cap: u32,
    ) -> bool {
        let scene_targets: Vec<&Target> = targets
            .iter()
            .filter(|t| t.dynamic && t.kind == "scene")
            .collect();
        if scene_targets.len() != self.surfaces.len() {
            return false;
        }
        for (slot, target) in self.surfaces.iter().zip(scene_targets.iter()) {
            if slot.monitor != target.mapping.monitor || slot.bounds != target_bounds(target) {
                return false;
            }
        }
        let fps = effective_scene_fps(config, &scene_targets, effective_fps_cap);
        self.set_fps_cap(fps);
        let volume = (config.settings.audio.volume as f32 / 100.0).clamp(0.0, 1.0);
        let muted = config.settings.audio.muted;
        self.set_muted(muted, config.settings.audio.volume);
        let _ = volume;

        let mut new_quality = self.quality;
        if render_scale_pct > 0 && render_scale_pct <= 100 {
            new_quality.render_scale_percent = render_scale_pct.clamp(50, 100) as u8;
        }
        let quality_same = new_quality.render_scale_percent == self.quality.render_scale_percent;
        let (new_paths, new_keys, new_viewports, new_shader_sizes, surface_renderer_idx) =
            build_slot_layout(&scene_targets);

        let empty = BTreeMap::new();
        let old_count = self.paths.len();
        let mut old_renderers = std::mem::take(&mut self.renderers);
        let mut old_pending = std::mem::take(&mut self.pending_loads);
        let mut old_sound_specs = std::mem::take(&mut self.slot_sound_specs);
        let old_keys = std::mem::take(&mut self.path_keys);
        let old_viewports = std::mem::take(&mut self.viewports);
        let old_shader_sizes = std::mem::take(&mut self.shader_sizes);
        let old_overrides = std::mem::take(&mut self.overrides_by_path);
        let old_options = std::mem::take(&mut self.options_by_path);

        let new_count = new_paths.len();
        let mut new_renderers: Vec<Option<Painter>> = (0..new_count).map(|_| None).collect();
        let mut new_sound_specs: Vec<Vec<frame_audio::SoundLayerSpec>> =
            vec![Vec::new(); new_count];
        let mut needs_load: Vec<usize> = Vec::new();

        for new_i in 0..new_count {
            let key = &new_keys[new_i];
            let want_ov = overrides_by_path.get(key).unwrap_or(&empty);
            let want_opt = options_by_path.get(key).unwrap_or(&empty);
            let reused = if quality_same {
                (0..old_count).find(|&old_i| {
                    old_renderers[old_i].is_some()
                        && old_keys[old_i] == *key
                        && old_viewports[old_i] == new_viewports[new_i]
                        && old_shader_sizes[old_i] == new_shader_sizes[new_i]
                        && old_overrides.get(&old_keys[old_i]).unwrap_or(&empty) == want_ov
                        && old_options.get(&old_keys[old_i]).unwrap_or(&empty) == want_opt
                })
            } else {
                None
            };
            if let Some(old_i) = reused {
                new_renderers[new_i] = old_renderers[old_i].take();
                new_sound_specs[new_i] = std::mem::take(&mut old_sound_specs[old_i]);
            } else {
                needs_load.push(new_i);
            }
        }

        // Cancel any superseded background loads and release replaced renderers before
        // queueing new loads so GPU textures are freed before replacement allocations land.
        for pending in old_pending.drain(..).flatten() {
            pending.cancel.store(true, Ordering::Release);
        }
        let dropped_any = old_renderers.iter().any(Option::is_some);
        let dropped_sound = old_sound_specs.iter().any(|v| !v.is_empty());
        drop(old_renderers);
        if dropped_any {
            self.gpu.wait_idle();
        }

        for (slot, &r_idx) in self.surfaces.iter_mut().zip(surface_renderer_idx.iter()) {
            slot.renderer = r_idx;
        }
        self.paths = new_paths;
        self.path_keys = new_keys;
        self.viewports = new_viewports;
        self.shader_sizes = new_shader_sizes;
        self.overrides_by_path = overrides_by_path.clone();
        self.options_by_path = options_by_path.clone();
        self.quality = new_quality;
        self.renderers = new_renderers;
        self.pending_loads = (0..new_count).map(|_| None).collect();
        self.slot_sound_specs = new_sound_specs;

        for idx in needs_load {
            self.spawn_load(idx);
        }
        self.refresh_auxiliary_monitors(dropped_sound);
        self.still_painted = false;
        self.idle_parked = false;
        self.last_input_at = Instant::now();
        if self.has_any_renderer() {
            self.present();
            self.settle_if_still();
        }
        true
    }

    /// Updates the scene render resolution scale live (50-100%) by asynchronously reloading
    /// non-shader scene renderers when the clamped percentage changes.
    pub(crate) fn set_render_scale(&mut self, render_scale_pct: u32) {
        if render_scale_pct == 0 {
            return;
        }
        let clamped = render_scale_pct.clamp(50, 100) as u8;
        if self.quality.render_scale_percent == clamped {
            return;
        }
        self.quality.render_scale_percent = clamped;
        self.rebuild_renderers(None);
    }

    /// Updates the target frame rate cap live without rebuilding renderers.
    pub(crate) fn set_fps_cap(&mut self, fps_cap: u32) {
        let fps = if fps_cap > 0 { fps_cap } else { 30 };
        self.period = Duration::from_micros(1_000_000 / u64::from(fps.max(1)));
    }

    /// All renderers of this session show the same frame forever unless their
    /// window or settings change (`SceneRenderer::is_strictly_static`).
    fn strictly_static(&self) -> bool {
        !self.is_loading()
            && self.renderers.iter().any(Option::is_some)
            && self.renderers.iter().flatten().all(Painter::is_static)
    }

    /// All renderers of this session have no autonomous time animation and only
    /// respond to cursor movement (`SceneRenderer::is_idle_parkable`).
    fn idle_parkable(&self) -> bool {
        !self.is_loading()
            && self.renderers.iter().any(Option::is_some)
            && self
                .renderers
                .iter()
                .flatten()
                .all(Painter::is_idle_parkable)
    }

    /// After a paint of a strictly static scene: let the GPU finish, hand the
    /// pages back and park the session. A still wallpaper then costs what a
    /// still picture does, as frame-rust's own runner does after its first frame.
    fn settle_if_still(&mut self) {
        if self.strictly_static() {
            self.gpu.wait_idle();
            rustywall_win::process::trim_working_set();
            self.still_painted = true;
            self.idle_parked = false;
        }
    }

    /// Paints every visible monitor. Each renderer advances once, on the visible monitor that
    /// holds the cursor (its scripts read the cursor there), and its other visible monitors
    /// show that same frame. Covered monitors stay untouched; a renderer with no visible
    /// monitor does not advance at all.
    fn present(&self) {
        self.paints.set(self.paints.get().wrapping_add(1));
        let cursor_on = |index: usize| {
            self.cursor
                .and_then(|(at, x, y)| (at == index).then_some((x, y)))
        };
        for (renderer_index, renderer) in self.renderers.iter().enumerate() {
            let Some(renderer) = renderer.as_ref() else {
                continue;
            };
            let mut order = visible_outputs(
                self.surfaces.len(),
                self.cursor.map(|(index, ..)| index),
                renderer_index,
                |index| self.surfaces[index].renderer,
                |index| self.surfaces[index].covered,
            )
            .peekable();
            if order.peek().is_none() {
                continue;
            }
            let outputs = order.map(|index| (&self.surfaces[index].surface, cursor_on(index)));
            match renderer {
                Painter::Scene(scene) => {
                    SceneMonitorSurface::render_scene_frame(&self.gpu, scene, self.elapsed as f32, outputs);
                }
                Painter::Shader(shader) => {
                    shader.advance(self.elapsed, shader_date());
                    shader.set_pressed(self.button_down && self.cursor_over_desktop);
                    SceneMonitorSurface::render_shader_frame(&self.gpu, shader, outputs);
                }
            }
        }
    }

    /// Rebuilds matching scene renderer(s) with new `project.json` user property overrides
    /// (frame-render reads user properties at load time).
    pub(crate) fn apply_user_properties(
        &mut self,
        target_key: Option<&str>,
        props: BTreeMap<String, serde_json::Value>,
    ) {
        let only_idx = target_key.and_then(|k| self.path_keys.iter().position(|p| p == k));
        if let Some(idx) = only_idx {
            let key = self.path_keys[idx].clone();
            if self.overrides_by_path.get(&key) == Some(&props) {
                return;
            }
            self.overrides_by_path.insert(key, props);
            self.rebuild_renderers(Some(idx));
        } else {
            for key in &self.path_keys {
                self.overrides_by_path.insert(key.clone(), props.clone());
            }
            self.rebuild_renderers(None);
        }
    }

    /// Rebuilds matching scene renderer(s) with new Scene options (bloom, fog, camera).
    pub(crate) fn apply_scene_options(
        &mut self,
        target_key: Option<&str>,
        options: BTreeMap<String, serde_json::Value>,
    ) {
        let only_idx = target_key.and_then(|k| self.path_keys.iter().position(|p| p == k));
        if let Some(idx) = only_idx {
            let key = self.path_keys[idx].clone();
            if self.options_by_path.get(&key) == Some(&options) {
                return;
            }
            self.options_by_path.insert(key, options);
            self.rebuild_renderers(Some(idx));
        } else {
            for key in &self.path_keys {
                self.options_by_path.insert(key.clone(), options.clone());
            }
            self.rebuild_renderers(None);
        }
    }

    fn rebuild_renderers(&mut self, only_index: Option<usize>) {
        for index in 0..self.paths.len() {
            if only_index.is_some_and(|want| want != index) {
                continue;
            }
            if is_shader_path(&self.paths[index].to_string_lossy()) {
                continue;
            }
            self.spawn_load(index);
        }
        self.still_painted = false;
        self.idle_parked = false;
        self.last_input_at = Instant::now();
    }

    pub(crate) fn set_paused(&mut self, paused: bool) {
        self.policy_paused = paused;
        self.apply_pause();
    }

    /// Tells which monitors are hidden behind other windows, in the order of the session's
    /// targets. Hidden monitors are not painted; when all are hidden the session pauses.
    pub(crate) fn set_covered(&mut self, covered: impl Iterator<Item = bool>) {
        let mut changed = false;
        for (slot, covered) in self.surfaces.iter_mut().zip(covered) {
            changed |= slot.covered != covered;
            slot.covered = covered;
        }
        if changed {
            // A still scene may have changed while this monitor was hidden.
            self.still_painted = false;
            self.idle_parked = false;
            self.last_input_at = Instant::now();
            self.apply_pause();
        }
    }

    fn apply_pause(&mut self) {
        let paused = self.policy_paused || self.surfaces.iter().all(|slot| slot.covered);
        if paused != self.paused {
            self.last_frame = Instant::now();
            // a resume paints again, also for a still scene that was parked
            self.still_painted = false;
            self.idle_parked = false;
            self.last_input_at = Instant::now();
            if paused && !self.is_loading() {
                // A paused scene should cost only the frame it leaves on screen: hand back
                // the script heap and the pages the load touched, as frame-tools does on pause.
                for renderer in scenes(&self.renderers) {
                    renderer.run_script_gc();
                }
                self.gpu.wait_idle();
                rustywall_win::process::trim_working_set();
            }
        }
        self.paused = paused;
        if let Some(sound) = &mut self.sound {
            sound.set_paused(paused || self.muted);
        }
        if let Some(audio) = &self.audio {
            audio.set_paused(paused);
        }
    }

    pub(crate) fn set_muted(&mut self, muted: bool, volume: i32) {
        self.muted = muted;
        self.volume = (volume as f32 / 100.0).clamp(0.0, 1.0);
        if let Some(sound) = &mut self.sound {
            sound.set_master_volume(if muted { 0.0 } else { self.volume });
            sound.set_paused(self.paused || muted);
        }
    }

    /// The still scene sits parked: nothing is painted until something it shows changes.
    pub(crate) fn parked(&self) -> bool {
        self.still_painted && !self.paused
    }

    /// Frames `present()` has advanced so far (also counts a paint that re-parks).
    pub(crate) fn paints(&self) -> u64 {
        self.paints.get()
    }

    pub(crate) fn next_frame_due(&self) -> Option<Instant> {
        if self.paused || !self.has_any_renderer() {
            return None;
        }
        // A parked still scene has no frame to paint: it only wakes now and then to look for a
        // change (a moved cursor, a rebuilt renderer, a monitor), so a still wallpaper costs
        // what a still picture does, as frame-rust's own runner does.
        if self.still_painted {
            return Some(self.last_frame + STILL_POLL);
        }
        if self.idle_parked {
            // Input-driven parallax scene parked at 0 FPS: lightweight 60 ms cursor poll wakes
            // immediately on pointer movement while keeping GPU utilization at 0%.
            return Some(self.last_frame + Duration::from_millis(60));
        }
        Some(self.next_due)
    }

    /// Samples the cursor and feeds cursor scripts / pointer buttons. Runs at
    /// frame cadence; only does work when a renderer asks for cursor input.
    fn update_cursor(&mut self) {
        let track = self
            .renderers
            .iter()
            .flatten()
            .any(Painter::needs_cursor_tracking);
        let buttons = scenes(&self.renderers).any(SceneRenderer::needs_pointer_buttons);
        if !track && !buttons {
            return;
        }
        let Some((x, y, down)) = rustywall_win::widget_providers::cursor_and_primary_button()
        else {
            return;
        };
        let desktop = over_desktop(x, y);
        let (x, y) = rustywall_win::dpi::cursor_in_pixels().unwrap_or((x, y));
        let hit = self.surfaces.iter().position(|slot| {
            let (left, top, right, bottom) = slot.bounds;
            x >= left && x < right && y >= top && y < bottom
        });
        let normalized = hit.map(|index| {
            let (left, top, right, bottom) = self.surfaces[index].bounds;
            let nx = ((x - left) as f32 / (right - left).max(1) as f32).clamp(0.0, 1.0);
            let ny = ((y - top) as f32 / (bottom - top).max(1) as f32).clamp(0.0, 1.0);
            (index, nx, ny)
        });
        let moved = match (self.cursor, normalized) {
            (Some((a, ax, ay)), Some((b, bx, by))) => {
                a != b || (ax - bx).abs() > 1e-4 || (ay - by).abs() > 1e-4
            }
            (None, None) => false,
            _ => true,
        };
        let was_down = self.button_down;
        self.button_down = down;
        self.cursor = normalized;
        self.cursor_over_desktop = desktop;
        let Some((index, nx, ny)) = normalized else {
            if buttons && was_down && !down {
                for renderer in scenes(&self.renderers) {
                    renderer.set_pointer_buttons(false, false);
                }
            }
            return;
        };
        let Some(Painter::Scene(renderer)) = self.renderers[self.surfaces[index].renderer].as_ref() else {
            return;
        };
        if buttons {
            let pressed = down && !was_down;
            renderer.set_pointer_buttons(down && desktop, pressed && desktop);
            if desktop {
                if pressed {
                    renderer.dispatch_cursor_down(nx, ny);
                }
                if was_down && !down {
                    renderer.dispatch_cursor_up(nx, ny);
                }
                if moved {
                    renderer.dispatch_cursor_move(nx, ny);
                }
            }
        } else if track && desktop && moved {
            renderer.dispatch_cursor_move(nx, ny);
        }
    }

    /// The graphics card was reset, by a driver update or a wallpaper that is too heavy. Nothing
    /// this session draws arrives any more.
    pub(crate) fn is_lost(&self) -> bool {
        self.gpu.is_device_lost()
    }

    pub(crate) fn tick(&mut self, now: Instant) {
        if self.paused {
            return;
        }
        let dt = now
            .saturating_duration_since(self.last_frame)
            .as_secs_f64()
            .min(0.25);
        self.last_frame = now;
        self.next_due = next_due(self.next_due, now, self.period);
        self.elapsed += dt;
        if let Some(audio) = &self.audio {
            let snapshot = audio.snapshot();
            for renderer in self.renderers.iter().flatten() {
                match renderer {
                    Painter::Scene(scene) => scene.set_audio_spectrum(snapshot),
                    Painter::Shader(shader) if shader.uses_sound() => {
                        shader.set_sound(&self.gpu, &snapshot);
                    }
                    Painter::Shader(_) => {}
                }
            }
        }
        if let Some(sound) = &mut self.sound {
            sound.tick();
        }
        if let Some(media) = &self.media {
            if let Some(snapshot) = media.snapshot_if_changed(&mut self.media_rev) {
                for renderer in scenes(&self.renderers) {
                    renderer.dispatch_media(&snapshot);
                }
            }
        }
        let mut triggers = 0usize;
        for renderer in scenes(&self.renderers) {
            for trigger in renderer.take_sound_triggers() {
                triggers += 1;
                if let Some(sound) = &mut self.sound {
                    sound.trigger_layer(&trigger);
                }
            }
        }
        let before = (self.cursor, self.button_down);
        self.update_cursor();
        let inputs_changed = before != (self.cursor, self.button_down);
        if inputs_changed || triggers > 0 {
            self.last_input_at = now;
            self.idle_parked = false;
        }
        if (self.still_painted || self.idle_parked) && !inputs_changed && triggers == 0 {
            // Parked still or input-idle scene: nothing it shows has changed, so nothing is painted.
            return;
        }
        self.present();
        self.settle_if_still();
        if !self.still_painted
            && self.idle_parkable()
            && now.saturating_duration_since(self.last_input_at) >= Duration::from_millis(350)
        {
            self.idle_parked = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_keep_their_rate_after_a_late_wake_up_and_skip_missed_ones() {
        let period = Duration::from_millis(33);
        let due = Instant::now();
        let late = due + Duration::from_millis(14);
        assert_eq!(next_due(due, late, period), due + period);
        let stalled = due + Duration::from_secs(5);
        assert_eq!(next_due(due, stalled, period), stalled + period);
    }

    #[test]
    fn covered_monitors_are_skipped_and_the_cursor_monitor_leads() {
        let renderers = [0, 0, 0];
        let covered = [true, false, false];
        let order = |covered: &[bool], cursor: Option<usize>, renderer: usize| {
            visible_outputs(
                renderers.len(),
                cursor,
                renderer,
                |index| renderers[index],
                |index| covered[index],
            )
            .collect::<Vec<_>>()
        };
        assert_eq!(order(&covered, Some(0), 0), vec![1, 2]);
        assert_eq!(order(&covered, Some(2), 0), vec![2, 1]);
        assert!(order(&[true, true, true], Some(1), 0).is_empty());

        let split = [0, 1, 0];
        let order = |covered: &[bool], cursor: Option<usize>, renderer: usize| {
            visible_outputs(
                split.len(),
                cursor,
                renderer,
                |index| split[index],
                |index| covered[index],
            )
            .collect::<Vec<_>>()
        };
        assert_eq!(order(&[false, false, false], Some(1), 0), vec![0, 2]);
        assert_eq!(order(&[true, false, true], Some(0), 0), Vec::<usize>::new());
        assert_eq!(order(&[true, false, false], Some(0), 0), vec![2]);
        assert_eq!(order(&[false, false, false], Some(1), 1), vec![1]);
    }

    #[test]
    fn coverage_rests_with_a_parked_scene_and_rechecks_on_paint_or_unpark() {
        let mut rest = SceneRest::default();
        // Animated scene: coverage runs as usual.
        assert_eq!(rest.step(false, 4), SceneRestStep::Run);
        // Parks after a paint: one normal pass, then the classifier rests.
        assert_eq!(rest.step(true, 5), SceneRestStep::Run);
        assert_eq!(rest.step(true, 5), SceneRestStep::Rest);
        assert!(rest.resting());
        assert_eq!(rest.step(true, 5), SceneRestStep::Rest);
        // A repaint that re-parks at once earns one look, then rests again.
        assert_eq!(rest.step(true, 6), SceneRestStep::LookAgain);
        assert!(!rest.resting());
        assert_eq!(rest.step(true, 6), SceneRestStep::Rest);
        // Leaving the park wakes the classifier once too.
        assert_eq!(rest.step(false, 7), SceneRestStep::LookAgain);
        assert_eq!(rest.step(false, 7), SceneRestStep::Run);
        // Resetting (a scene session was dropped) forgets the old paint count.
        rest.reset();
        assert_eq!(rest.step(true, 1), SceneRestStep::Run);
        assert_eq!(rest.step(true, 1), SceneRestStep::Rest);
    }
}
