# Changelog

What changed in each RustyWallpaper release, newest first. The GitHub release page has the same notes, and the app shows them under Preferences → Updates.

## 0.6.4 - 2026-12-31

Major performance, memory, and responsiveness overhaul:

- **Studio UI smoothness & scrolling**: fixed Installed library mouse-wheel scrolling, added full viewport virtualization for 100+ wallpapers, bounded LRU thumbnail caching, and off-thread 360px static poster generation (eliminating UI jank and 1+ GB image bloat).
- **Zero-copy `.pkg` & GPU BC1/BC3 texture cache**: `.pkg` archives open via Win32 read-only memory mapping with zero heap copies; large uncompressed scene textures and 8K spritesheets compress on the GPU via WGSL Compute Shaders to BC1/BC3 (PSNR ≥ 40 dB) with a 512 MiB LRU `.rwtex`/`.rwsheet` disk cache. Warm switching of 86 MB / 505 MB-spritesheet scenes drops from >10 s (IPC timeout) to ~0.87 s while cutting peak load Working Set by 72%.
- **Shared RenderTarget pool & VRAM reduction**: transient effect ping-pong render targets share a `GpuContext`-level `Weak` pool across monitors, coarse-bucket large non-compose effect RTs, reuse free ping-pong slots for stateless FBOs (`blurprecise`), and skip oversized top mip levels on native 4K/5K BC textures — cutting dual-2K Dedicated VRAM from ~1,350+ MB to ~460 MB and Private Commit from 1,427 MB to ~565 MB.
- **Async scene hot-swap & hibernation**: two-stage off-thread `PreparedScene` loading eliminates `IPC operation timeout` / `Win32=121`; per-monitor incremental swaps preserve unaffected displays; fullscreen/covered hibernation frees GPU memory; input-driven parallax scenes park at 0 FPS when the cursor is still; live Render size presets (100% / 85% / 75% / 65%) apply directly from the inspector.
- **Leaner IPC, packaging & idle footprint**: added compact `status-lite` polling (-83% payload), direct in-memory NamedPipe settings/config IPC (zero temp JSON disk writes), in-process WGSL shader cache + `wgpu::PipelineCache`, minimized `HyperGlass` teardown, unified Clear cache for `.rwtex`/pipeline/shader caches, and removed unused `rav1e` AV1 encoder bloat (-10.9 MB binary size).

## 0.6.3 - 2026-12-30

- A standalone copy now updates itself: at start it checks for a newer release and installs it. Preferences → Updates turns that off; copies installed through RustyFiles update through RustyFiles.
- Web wallpapers can seek: video and audio inside a page answer Range requests, and mouse wheel turns reach the page under the pointer.
- The Preferences pages fold into sections that remember whether they were open, a Theme setting picks System, Dark, Light or Glass, and buttons press in when clicked.
- An empty library offers Browse Workshop, the download sites and Open library folder, and the studio reopens on the page you left.
- Ctrl+, opens Preferences, Ctrl+F focuses the search on the page in front, and the arrow keys with Enter pick a wallpaper.
- Removing a wallpaper from the library leaves an Undo toast; the removed files stay until it closes.
- Scene fixes: 3D models draw see-through parts after solid ones, text sits where Wallpaper Engine puts it, `systemfont_<family>` loads an installed font, and particles follow Wallpaper Engine's trail and size defaults.
- An OLED on-time limit pauses the wallpaper after the daily hours you set.
- Simplified Chinese wording rewritten throughout.

## 0.6.2 - 2026-12-28

- Playback speeds with two decimals like 0.95 apply again instead of failing as an unknown engine command.
- Span and Per Display survive an Apply or a mode click while the engine is stopped: the studio now sends its display mode with every wallpaper.
- When the engine refuses a wallpaper, its reason shows as a toast instead of nothing happening.
- Korean is a studio language now.
- Ctrl+Alt+W is no longer registered always, so AltGr+W types `?` again on ABNT2 and other AltGr layouts. Win+T opens the selector; another shortcut can be set under Preferences → Hotkeys.
- The tab count picks an installed monospace font (Cascadia Mono or Consolas).

## 0.6.1 - 2026-12-27

- Clear cache under Preferences → Advanced settings → Diagnostics removes cached posters, Store previews, Workshop thumbnails and the old App Wheel files. Updates from earlier versions offer to clear the wheel files once.
- Two optional switches under Preferences → Desktop → Show on desktop keep the Windows desktop background and the lock screen on the static frame of the wallpaper you are playing.
- Pick a new app icon in Preferences: four designs, six colours, or your own image.
- The Store searches NASA, Wikimedia Commons and Openverse at the same time, with previews that load and installs that work.
- The Workshop grid appears first and fills in thumbnails in the background; subscribed items in your library get an Apply button.
- The ffmpeg download is checked against gyan.dev's published SHA-256 before anything runs.

## 0.6.0 - 2026-12-26

- The built-in Store browses and installs wallpapers without leaving the studio.
- Scene options cover the full Wallpaper Engine set, including HDR bloom, height fog and per-bone puppet physics. The inspector edits bloom, fog, wind, gravity and camera settings for a scene.
- Scene and web properties show every `project.json` property, and edits go straight to the running wallpaper.
- Workshop items already in the Steam library show creator, tags, last update and removed state, refreshed on demand.
- HUD settings sit above the live stats so clicks register reliably; switch tracks no longer swallow their own clicks.
- Quitting from the tray stops the engine as well.
- The App Wheel is gone and ffmpeg can be installed from Preferences.

## 0.5.3 - 2026-12-25

- Preferences has a category rail in the RustyFiles style: Appearance, Playback, Desktop, Automation, Advanced settings and About, each with pages and cards. The search box in the rail finds a setting by its name or description and jumps to the card.
- Performance shows only the numbers, the charts and the live cost. The playback dials moved to Preferences > Playback > Frame rate, size and memory, and the when-to-pause rules to Preferences > Pause.
- The Displays page scrolls to its lower controls again.
- Dragging a wallpaper onto a display highlights the display under the pointer, and a wallpaper never shown before applies on the first drop.

## 0.5.2 - 2026-12-25

- The whole studio speaks 12 languages: Turkish, German, Spanish, French, Brazilian Portuguese, Russian, Simplified and Traditional Chinese, Japanese, Hindi, Malayalam and Gujarati. It follows `look.json`'s `language`, then `--lang`, then Windows; unknown languages fall back to English.
- The studio follows rustyfiles' `look.json`: theme and colours, accent, font and text size, language, window material and HyperGlass. Without a file it still reads an older RustyFiles `settings.toml`. Windows 10 2004 and newer is supported, with a solid window where Mica is not available.
- Web and scene wallpapers pause while windows cover them, and a fully covered output advances no frames. Visible monitors in one renderer share a decode and a single advance.
- The selected glass tab gets a clearer lens and sits flat when the window is maximized.
- Lighter copies encode at below-normal priority on half the cores, and a confirm appears before a copy is made when asked.
- Live cost reports the engine's own CPU and private memory as a share of this PC, with total RAM and core count.
- Diagnostics: `studio.log`, `crash.log` and `glass.log`, an Open log folder button, and GitHub bug and feature forms.
- Windows 10 classic shell detection is fixed, so a Progman that lost its DefView still counts as the shell.
- The README has a new front page with a logo, screenshots and highlights, translated into all 12 languages.

## 0.5.1 - 2026-12-23

- The title bar pill says why the wallpaper is paused ("Paused · fullscreen on this display", "Paused · paused by app rule") and lists each display on hover.
- Library tiles wear a kind badge (Video, Scene, Web, GIF, Image) with the file's size on hover.
- **Ctrl+K** opens the command palette beside **Ctrl+Shift+P**; typing a wallpaper's name lists it and Enter applies it. Adds Go to Displays and Mute / unmute sounds.
- Deleting or clearing a playlist, removing a playlist item and Reset defaults leave a toast with an Undo for six seconds.
- On the Displays page the Wallpapers card above the map is draggable: drop a wallpaper on a monitor to give it that display.
- Performance opens with a Live cost card: the engine's own CPU sampled every 2 s as a bar trace over the last minute, and the quality preset this PC's tier supports with one click.
- An empty library invites a drop instead of going blank.

## 0.5.0 - 2026-12-23

First public release.

- Video, image, GIF, web page and scene wallpapers, one shared decoder per file across outputs, fade and circle-reveal transitions.
- Scenes: SceneScript, live user properties, WASAPI audio spectrum, the system media feed and cursor tracking.
- Studio on gpui-kit with the rustyfiles palette and glass, widgets, playlists, tray, global hotkey and Lighten video copies.
- Update check against this repository (check only at that time; the download and install half arrived later).
