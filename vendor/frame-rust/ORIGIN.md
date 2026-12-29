# Vendored frame-rust web and scene crates

`vendor/frame-rust/{web,scene,audio,pkg,script,render}` (`frame-web`,
`frame-scene`, `frame-audio`, `frame-pkg`, `frame-script`, `frame-render`)
come from frame-rust 2.5.0, commit 2db4929,
<https://github.com/aliumutidiz/frame-rust>, licensed MIT OR Apache-2.0
(`LICENSE-MIT`, `LICENSE-APACHE` beside this file). v2.5.0 is the last
release under that license: upstream relicensed to GPL-3.0-only on
2026-12-22 (commit ce5811a), so nothing newer is taken from it.

What was taken, with local changes: every crate's manifest was rewritten
from the workspace-inheriting form to explicit `version`/`edition = "2024"`/
`license`/`publish = false` fields (this workspace is edition 2021), and the
`[lints] workspace = true` sections were dropped. Source files are at 2.5.0
except where this repo had its own edits:
- `render/src/scene_renderer.rs` is still the 2.3.3 file plus our local work
  (multi-output frames, typed uniform plan, camera shake, fog/bloom overrides,
  bone physics step, shader wallpaper overlay), so the 2.5.0 renderer changes
  — colour adjustments, composite layers, effects on transparent layers,
  MDAT puppet attachments, texture resolution uniforms, parallax cursor — are
  not in yet. The rest of the 2.5.0 renderer files are present and compile
  against it, with the few compatibility edits that took.
- `render/src/scene_renderer.rs` draws a 3D model's solid submeshes before
  its see-through ones (each group keeps the model's load order).
- `render/src/text.rs` centres text vertically the way Wallpaper Engine does
  (first baseline half an ascender below the middle) and resolves
  `systemfont_<family>` font references through the Windows font registry
  (`Win32_System_Registry` feature on the existing `windows` 0.101 dep).
- `render/src/scene_renderer.rs` paces each monitor surface: at most
  `FRAMES_IN_FLIGHT` (2) frames may still run on the device before the next
  one waits for the oldest. `render_to_view`, `repeat_to_view` and `paint`
  return the `wgpu::SubmissionIndex` for that bookkeeping.
- `render/src/particles.rs` carries the 2.5.0 behaviour (rope renderer,
  control-point emitters, vortex v2, turbulent spawn parameters, cursor-less
  hints) on top of our typed operator / spawn-initializer plan. Trail stretch
  (`spritetrail_stretch`): length default 0.05, cap 10, no floor, nothing drawn
  while still. `sizerandom` starts at 0 and `turbulentvelocityrandom` at 100-250;
  `sizechange` applies the object's size override once more.
- `render/src/puppet.rs` keeps our bone-physics step inside the 2.5.0
  world-pose stage.
- `pkg/src/mdl.rs` reads every clip of an `MDLA0007` section: each clip
  carries one extra 32-bit value after its tail (see `docs/formats/mdl.md`).
- `audio/src/sound.rs` loops by re-decoding instead of `repeat_infinite`,
  on top of the 2.5.0 track cycle.

- `web/` (`web/src/host.rs`): `WebWallpaperView::build_for_window`: one
  WebView2 child window per monitor through `wry` (`build_as_child`), the
  `wallpaper://` protocol for local assets, the Wallpaper Engine preload shim
  and its IPC inbox, pause/mute, resize, mouse forwarding, and
  `resolve_web_wallpaper_input` (Wallpaper Engine folder with `project.json`,
  folder with `index.html`, or a direct `.html` file). Local edits:
  `web_wallpaper_data_dir()` points at
  `%LOCALAPPDATA%\RustyWallpaper\webview-wallpaper` instead of frame-rust's own
  folder, and the shim adds `window.wallpaperRequestMediaAction(action)`
  (`playpause`, `next`, `previous`), which is not a Wallpaper Engine API:
  page-side media buttons that the engine forwards to the system media session.
- `web/src/shim.rs`: the Wallpaper Engine Web API compatibility layer
  (`window.wallpaperPropertyListener`, `wallpaperRegisterAudioListener`,
  `applyUserProperties`, `applyGeneralProperties` and the media events),
  including the timer-paced `requestAnimationFrame` cap and frozen frame
  while paused.
- `web/src/protocol.rs`: the custom `wallpaper://` scheme that serves files
  from the wallpaper folder only.
- `web/src/media_host.rs`: `MediaWallpaperView` (an image/GIF/video wallpaper
  shown inside WebView2 through the `media://` scheme). Kept for reference;
  RustyWallpaper's engine presents video, images and GIFs itself.
- `web/src/error.rs`, `web/src/lib.rs`: error type and re-exports.
- `scene/` (`scene/src/*`): the full `frame-scene` crate: `project.rs`
  (`WallpaperProject`), `scene.rs` (scene.json model), `material.rs`,
  `particle.rs`, `config.rs`, `library.rs`, `steam.rs`, `stream.rs`,
  `youtube.rs`, `flex.rs`, `jsonc.rs`.
- `pkg/` (`frame-pkg`): `.pkg` archive reader and the Wallpaper Engine texture
  formats (`.tex`), with `lz4_flex`.
- `audio/` (`frame-audio`): scene audio playback (rodio) and the FFT the
  audio-reactive shaders read; Windows Media Foundation / WASAPI glue via the
  `windows` 0.101 crate its manifest asks for.
- `script/` (`frame-script`): QuickJS (`rquickjs`) SceneScript runtime bound to
  the scene, audio and material models.
- `render/` (`frame-render`): the wgpu scene renderer — `context.rs`
  (`GpuContext`, instance/adapter/device), `scene_renderer.rs`
  (`SceneRenderer::load_for_viewport_with_quality`, `SceneMonitorSurface`,
  `render_scene_frame`), `assets.rs` (`SceneAssetSource::open`),
  `we_shader.rs` (Wallpaper Engine GLSL → WGSL through naga), particles,
  puppet, live2d, text, timeline, video textures. Local addition:
  `shader_wallpaper.rs` and `shader_source.rs` (Shadertoy-style shader files), shown through
  `SceneMonitorSurface::render_shader_frame`.

The workspace root lists all six crates as members;
`cargo check --release -p frame-scene -p frame-pkg -p frame-audio -p frame-script -p frame-render`
passes in this tree. The engine's web session (`rustywallpaper-runtime/src/web.rs`)
uses `frame-web`; the scene session (`rustywallpaper-runtime/src/scene.rs`) uses
`frame-render` with `SceneAssetSource`, one `SceneMonitorSurface` per scene
output host and one `SceneRenderer` per distinct scene path.

Not vendored: `crates/tools` (the upstream CLI/harness), `crates/app` (the
desktop host).
