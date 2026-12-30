//! Scene options: the Wallpaper Engine "Scene options" tab for a scene
//! project (bloom, general colours, distance fog, camera, parallax, shake).
//!
//! The overrides are stored per canonical project folder in
//! `scene-options.json`, keyed by the same `general` names `scene.json`
//! uses. The engine merges them over the file when it loads the renderer, so
//! the user's Wallpaper Engine project is never edited.

use gpui_kit::component::slider::{SliderEvent, SliderState, SliderValue};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::path::{Component, Path, PathBuf};

use crate::palette::Palette;
use crate::we_props;
use crate::Studio;

#[derive(Clone, Copy)]
enum Kind {
    Bool,
    Number {
        min: f64,
        max: f64,
        step: f64,
        decimals: u8,
        default: f64,
    },
    Color {
        default: &'static str,
    },
    Vector {
        default: &'static str,
    },
}

#[derive(Clone, Copy)]
struct OptDef {
    key: &'static str,
    label: &'static str,
    kind: Kind,
}

const fn number(
    key: &'static str,
    label: &'static str,
    min: f64,
    max: f64,
    step: f64,
    decimals: u8,
    default: f64,
) -> OptDef {
    OptDef {
        key,
        label,
        kind: Kind::Number {
            min,
            max,
            step,
            decimals,
            default,
        },
    }
}

const fn boolean(key: &'static str, label: &'static str) -> OptDef {
    OptDef {
        key,
        label,
        kind: Kind::Bool,
    }
}

const fn color(key: &'static str, label: &'static str, default: &'static str) -> OptDef {
    OptDef {
        key,
        label,
        kind: Kind::Color { default },
    }
}

const fn vector(key: &'static str, label: &'static str, default: &'static str) -> OptDef {
    OptDef {
        key,
        label,
        kind: Kind::Vector { default },
    }
}

/// Every Scene option the renderer in this build honors. Order is the panel's
/// reading order, split into sections by `ROWS`.
const OPTIONS: &[OptDef] = &[
    color("clearcolor", "Background color", "0 0 0"),
    color("ambientcolor", "Ambient color", "0.5 0.5 0.5"),
    color("skylightcolor", "Sky reflection color", "0.5 0.5 0.5"),
    boolean("bloom", "Bloom"),
    number("bloomstrength", "Strength", 0.0, 10.0, 0.1, 1, 2.0),
    number("bloomthreshold", "Threshold", 0.0, 1.0, 0.01, 2, 0.65),
    color("bloomtint", "Tint", "1 1 1"),
    boolean("hdr", "HDR bloom"),
    number("bloomhdrstrength", "HDR strength", 0.0, 10.0, 0.1, 1, 2.0),
    number("bloomhdrthreshold", "HDR threshold", 0.0, 4.0, 0.01, 2, 1.0),
    number("bloomhdrfeather", "Feather", 0.0, 1.0, 0.01, 2, 0.1),
    number("bloomhdrscatter", "Scatter", 0.0, 2.0, 0.05, 2, 1.619),
    number("bloomhdriterations", "Iterations", 1.0, 8.0, 1.0, 0, 8.0),
    boolean("fogdistance", "Distance fog"),
    color("fogdistancecolor", "Fog color", "0 0 0"),
    number("fogdistancestart", "Start", 0.0, 500.0, 1.0, 0, 0.0),
    number("fogdistanceend", "End", 0.0, 500.0, 1.0, 0, 500.0),
    number("fogdistancestartdensity", "Start density", 0.0, 1.0, 0.01, 2, 0.0),
    number("fogdistanceenddensity", "End density", 0.0, 1.0, 0.01, 2, 1.0),
    boolean("fogheight", "Height fog"),
    color("fogheightcolor", "Height fog color", "0 0 0"),
    number("fogheightstart", "Height start", -1000.0, 1000.0, 0.1, 1, 1.0),
    number("fogheightend", "Height end", -1000.0, 1000.0, 0.1, 1, -3.0),
    number("fogheightstartdensity", "Start density", 0.0, 1.0, 0.01, 2, 0.0),
    number("fogheightenddensity", "End density", 0.0, 1.0, 0.01, 2, 1.0),
    boolean("windenabled", "Wind"),
    vector("winddirection", "Wind direction", "0.707 0.707 0"),
    number("windstrength", "Wind strength", 0.0, 20.0, 0.1, 1, 1.0),
    vector("gravitydirection", "Gravity direction", "0 -1 0"),
    number("gravitystrength", "Gravity strength", 0.0, 50.0, 0.1, 1, 1.0),
    number("fov", "Field of view", 5.0, 170.0, 1.0, 0, 50.0),
    number("perspectiveoverridefov", "Field of view", 5.0, 170.0, 1.0, 0, 50.0),
    number("nearz", "Near Z", 0.001, 10.0, 0.01, 2, 0.01),
    number("farz", "Far Z", 11.0, 30000.0, 10.0, 0, 10000.0),
    number("zoom", "Camera zoom", 1.0, 3.0, 0.05, 2, 1.0),
    boolean("cameraparallax", "Camera parallax"),
    number("cameraparallaxamount", "Amount", 0.0, 2.0, 0.05, 2, 0.5),
    number(
        "cameraparallaxmouseinfluence",
        "Mouse influence",
        -1.0,
        1.0,
        0.05,
        2,
        0.5,
    ),
    boolean("camerashake", "Camera shake"),
    number("camerashakespeed", "Speed", 0.0, 5.0, 0.1, 1, 1.0),
];

/// `camerashakeamplitude` and `camerashakeroughness` live in their own array
/// so the main options list stays easy to read.
const SHAKE_OPTIONS: &[OptDef] = &[
    number("camerashakeamplitude", "Amplitude", 0.0, 1.0, 0.01, 2, 0.5),
    number("camerashakeroughness", "Roughness", 0.0, 2.0, 0.05, 2, 1.0),
];

#[derive(Clone, Copy)]
enum Row {
    Section(&'static str),
    Option(&'static str),
    /// Camera FOV has two storage keys; the 2D scene uses `perspectiveoverridefov`.
    Fov,
}

const ROWS: &[Row] = &[
    Row::Section("General"),
    Row::Option("clearcolor"),
    Row::Option("ambientcolor"),
    Row::Option("skylightcolor"),
    Row::Section("Bloom"),
    Row::Option("bloom"),
    Row::Option("bloomstrength"),
    Row::Option("bloomthreshold"),
    Row::Option("bloomtint"),
    Row::Option("hdr"),
    Row::Option("bloomhdrstrength"),
    Row::Option("bloomhdrthreshold"),
    Row::Option("bloomhdrfeather"),
    Row::Option("bloomhdrscatter"),
    Row::Option("bloomhdriterations"),
    Row::Section("Fog"),
    Row::Option("fogdistance"),
    Row::Option("fogdistancecolor"),
    Row::Option("fogdistancestart"),
    Row::Option("fogdistanceend"),
    Row::Option("fogdistancestartdensity"),
    Row::Option("fogdistanceenddensity"),
    Row::Option("fogheight"),
    Row::Option("fogheightcolor"),
    Row::Option("fogheightstart"),
    Row::Option("fogheightend"),
    Row::Option("fogheightstartdensity"),
    Row::Option("fogheightenddensity"),
    Row::Section("Physics"),
    Row::Option("windenabled"),
    Row::Option("winddirection"),
    Row::Option("windstrength"),
    Row::Option("gravitydirection"),
    Row::Option("gravitystrength"),
    Row::Section("Camera"),
    Row::Fov,
    Row::Option("nearz"),
    Row::Option("farz"),
    Row::Option("zoom"),
    Row::Option("cameraparallax"),
    Row::Option("cameraparallaxamount"),
    Row::Option("cameraparallaxmouseinfluence"),
    Row::Option("camerashake"),
    Row::Option("camerashakespeed"),
    Row::Option("camerashakeamplitude"),
    Row::Option("camerashakeroughness"),
];

fn opt_def(key: &str) -> Option<&'static OptDef> {
    OPTIONS
        .iter()
        .chain(SHAKE_OPTIONS.iter())
        .find(|def| def.key == key)
}

fn default_value(def: &OptDef) -> serde_json::Value {
    match def.kind {
        Kind::Bool => serde_json::Value::Bool(false),
        Kind::Number { default, .. } => serde_json::json!(default),
        Kind::Color { default } | Kind::Vector { default } => {
            serde_json::Value::String(default.to_string())
        }
    }
}

fn opt_number(value: &serde_json::Value) -> Option<f64> {
    let number = match value {
        serde_json::Value::Number(n) => n.as_f64()?,
        serde_json::Value::String(s) => s.trim().parse::<f64>().ok()?,
        _ => return None,
    };
    number.is_finite().then_some(number)
}

fn opt_bool(value: &serde_json::Value) -> Option<bool> {
    match value {
        serde_json::Value::Bool(b) => Some(*b),
        serde_json::Value::Number(n) => n.as_f64().map(|v| v != 0.0),
        serde_json::Value::String(s) => match s.trim().to_ascii_lowercase().as_str() {
            "true" | "1" | "on" => Some(true),
            "false" | "0" | "off" => Some(false),
            _ => None,
        },
        _ => None,
    }
}

fn parse_vector_text(text: &str) -> Option<[f64; 3]> {
    let mut parts = text.split_whitespace();
    let x = parts.next()?.parse::<f64>().ok()?;
    let y = parts.next()?.parse::<f64>().ok()?;
    let z = parts.next()?.parse::<f64>().ok()?;
    if parts.next().is_some() || !x.is_finite() || !y.is_finite() || !z.is_finite() {
        return None;
    }
    Some([x, y, z])
}

fn effective_value(
    def: &OptDef,
    raw: &serde_json::Map<String, serde_json::Value>,
    overrides: &serde_json::Map<String, serde_json::Value>,
) -> serde_json::Value {
    let candidate = overrides.get(def.key).or_else(|| raw.get(def.key));
    let Some(candidate) = candidate else {
        return default_value(def);
    };
    match def.kind {
        Kind::Bool => opt_bool(candidate)
            .map(serde_json::Value::Bool)
            .unwrap_or_else(|| default_value(def)),
        Kind::Number { min, max, .. } => opt_number(candidate)
            .map(|v| v.clamp(min, max))
            .map(|v| serde_json::json!(v))
            .unwrap_or_else(|| default_value(def)),
        Kind::Color { .. } => {
            if we_props::color_rgb(candidate).is_some() {
                candidate.clone()
            } else {
                default_value(def)
            }
        }
        Kind::Vector { .. } => {
            if candidate
                .as_str()
                .is_some_and(|text| parse_vector_text(text).is_some())
            {
                candidate.clone()
            } else {
                default_value(def)
            }
        }
    }
}

fn number_text(value: f64, decimals: u8) -> String {
    format!("{:.*}", decimals as usize, value)
}

/// Reads the project's own `scene.json` `general` block as JS-free values,
/// cached by `(dir, project.json mtime, scene.json mtime)` so inspector
/// repaints never re-read multi-MB `scene.json` files on the UI thread.
fn scene_general_from_file(dir: &Path) -> serde_json::Map<String, serde_json::Value> {
    use std::sync::{Mutex, OnceLock};
    let mtime_of = |p: PathBuf| -> u64 {
        p.metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0)
    };
    let proj_stamp = mtime_of(dir.join("project.json"));
    let scene_stamp = mtime_of(dir.join("scene.json"));
    let cache_key = (dir.to_path_buf(), proj_stamp, scene_stamp);
    static CACHE: OnceLock<
        Mutex<std::collections::HashMap<(PathBuf, u64, u64), serde_json::Map<String, serde_json::Value>>>,
    > = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(std::collections::HashMap::new()));
    if let Ok(map) = cache.lock()
        && let Some(hit) = map.get(&cache_key)
    {
        return hit.clone();
    }
    let mut general = serde_json::Map::new();
    let project_file = std::fs::read_to_string(dir.join("project.json"))
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .and_then(|project| {
            project
                .get("file")
                .and_then(|v| v.as_str())
                .map(str::to_string)
        })
        .filter(|file| {
            let path = Path::new(file);
            !file.is_empty()
                && file.to_ascii_lowercase().ends_with(".json")
                && !path.is_absolute()
                && path.components().all(|c| matches!(c, Component::Normal(_) | Component::CurDir))
        })
        .unwrap_or_else(|| "scene.json".to_string());
    let Ok(text) = std::fs::read_to_string(dir.join(project_file)) else {
        if let Ok(mut map) = cache.lock() {
            map.insert(cache_key, general.clone());
        }
        return general;
    };
    let Ok(doc) = serde_json::from_str::<serde_json::Value>(&text) else {
        if let Ok(mut map) = cache.lock() {
            map.insert(cache_key, general.clone());
        }
        return general;
    };
    let Some(block) = doc.get("general").and_then(|v| v.as_object()) else {
        if let Ok(mut map) = cache.lock() {
            map.insert(cache_key, general.clone());
        }
        return general;
    };
    for (key, value) in block {
        let base = value
            .as_object()
            .and_then(|obj| obj.get("value"))
            .filter(|v| !v.is_null())
            .unwrap_or(value);
        if !base.is_null() {
            general.insert(key.clone(), base.clone());
        }
    }
    if let Ok(mut map) = cache.lock() {
        if map.len() > 32 {
            map.clear();
        }
        map.insert(cache_key, general.clone());
    }
    general
}

fn is_2d_scene(general: &serde_json::Map<String, serde_json::Value>) -> bool {
    general
        .get("orthogonalprojection")
        .is_some_and(|v| v.is_object())
}

fn scene_option_slider_id(project: &str, key: &str) -> usize {
    let mut hash = 0xcbf29ce484222325usize;
    for byte in project.bytes().chain([0]).chain(b"sceneopt".iter().copied()).chain(key.bytes()) {
        hash ^= byte as usize;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    2_000_000_000 + hash % 1_000_000_000
}

impl Studio {
    fn queue_scene_option_send(&mut self, dir: PathBuf, cx: &mut Context<Self>) {
        self.scene_opt_send_gen = self.scene_opt_send_gen.wrapping_add(1);
        let generation = self.scene_opt_send_gen;
        self.scene_opt_send_later = Some(dir);
        cx.spawn(async move |this, cx| {
            let _ = cx
                .background_executor()
                .timer(std::time::Duration::from_millis(140))
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.scene_opt_send_gen == generation {
                    if let Some(dir) = this.scene_opt_send_later.take() {
                        let still_selected = this
                            .selected
                            .and_then(|i| this.videos.get(i))
                            .is_some_and(|current| current == &dir);
                        if still_selected {
                            this.send_scene_options(&dir, cx);
                        }
                    }
                }
            });
        })
        .detach();
    }

    /// Creates a slider entity for each numeric Scene option of the selected
    /// scene. Existing sliders stay so their values survive re-renders.
    pub(crate) fn ensure_scene_option_sliders(&mut self, cx: &mut Context<Self>) {
        let Some(dir) = self
            .selected
            .and_then(|i| self.videos.get(i))
            .cloned()
            .filter(|v| crate::state::media_kind(v) == "scene" && v.is_dir())
        else {
            return;
        };
        let project = std::fs::canonicalize(&dir)
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|_| dir.to_string_lossy().into_owned());
        let raw = scene_general_from_file(&dir);
        let overrides = self.scene_options.get(&project).cloned().unwrap_or_default();
        for def in OPTIONS.iter().chain(SHAKE_OPTIONS.iter()) {
            let Kind::Number { min, max, step, .. } = def.kind else {
                continue;
            };
            let pair = (project.clone(), def.key.to_string());
            if self.scene_opt_sliders.contains_key(&pair) {
                continue;
            }
            let start = effective_value(def, &raw, &overrides)
                .as_f64()
                .unwrap_or(min)
                .clamp(min, max);
            let slider = cx.new(|_| {
                SliderState::new()
                    .min(min as f32)
                    .max(max as f32)
                    .step(step as f32)
                    .default_value(SliderValue::Single(start as f32))
            });
            let project_c = project.clone();
            let key_c = def.key.to_string();
            let dir_c = dir.clone();
            cx.subscribe(&slider, move |this, _, ev: &SliderEvent, cx| {
                let value = match ev {
                    SliderEvent::Change(SliderValue::Single(v))
                    | SliderEvent::Release(SliderValue::Single(v)) => *v as f64,
                    _ => return,
                };
                this.scene_options
                    .entry(project_c.clone())
                    .or_default()
                    .insert(key_c.clone(), serde_json::json!(value));
                match ev {
                    SliderEvent::Change(SliderValue::Single(_)) => {
                        this.queue_scene_option_send(dir_c.clone(), cx);
                    }
                    SliderEvent::Release(SliderValue::Single(_)) => {
                        crate::state::save_scene_options(&this.scene_options);
                        this.scene_opt_send_later = None;
                        this.scene_opt_send_gen = this.scene_opt_send_gen.wrapping_add(1);
                        this.send_scene_options(&dir_c, cx);
                    }
                    _ => return,
                }
                cx.notify();
            })
            .detach();
            self.scene_opt_sliders.insert(pair, slider);
        }
    }

    /// The "Scene options" SettingsCard for the selected scene folder, or
    /// `None` when the selected wallpaper is not a scene folder.
    pub(crate) fn scene_options_card(
        &self,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let dir = self
            .selected
            .and_then(|i| self.videos.get(i))
            .cloned()
            .filter(|v| crate::state::media_kind(v) == "scene" && v.is_dir())?;
        let project = std::fs::canonicalize(&dir)
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|_| dir.to_string_lossy().into_owned());
        let raw = scene_general_from_file(&dir);
        let overrides = self.scene_options.get(&project).cloned().unwrap_or_default();
        let is_2d = is_2d_scene(&raw);

        let mut body = v_flex().w_full().gap_2();
        if let Some(editing) = self.scene_opt_editing.clone() {
            if let Some(def) = opt_def(&editing) {
                if matches!(def.kind, Kind::Color { .. } | Kind::Vector { .. }) {
                    let label = def.label;
                    body = body.child(
                        v_flex()
                            .w_full()
                            .gap_1()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(p.text_secondary)
                                    .child(crate::i18n::tf(
                                        "Editing {label} · press Enter to save",
                                        &[("label", crate::i18n::t(label).to_string())],
                                    )),
                            )
                            .child(self.pref_field(p, "scene-opt-field", self.scene_opt_state.clone())),
                    );
                }
            }
        }

        for row in ROWS {
            let key = match row {
                Row::Section(title) => {
                    body = body.child(
                        div()
                            .w_full()
                            .pt_2()
                            .text_xs()
                            .text_color(p.text_secondary)
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(crate::i18n::t(title).to_string()),
                    );
                    continue;
                }
                Row::Option(key) => key,
                Row::Fov => {
                    if is_2d {
                        "perspectiveoverridefov"
                    } else {
                        "fov"
                    }
                }
            };
            let Some(def) = opt_def(key) else {
                continue;
            };
            let current = effective_value(def, &raw, &overrides);
            let label = def.label;
            match def.kind {
                Kind::Bool => {
                    let on = current.as_bool().unwrap_or(false);
                    let project_c = project.clone();
                    let key_c = key.to_string();
                    let dir_c = dir.clone();
                    body = body.child(
                        h_flex()
                            .w_full()
                            .gap_2()
                            .items_center()
                            .py_1()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_sm()
                                    .text_color(p.text)
                                    .child(crate::i18n::t(label).to_string()),
                            )
                            .child(
                                self.switch_control(
                                    p,
                                    ElementId::Name(format!("sceneopt-toggle-{key}").into()),
                                    on,
                                    cx,
                                    move |this, cx| {
                                        this.scene_options
                                            .entry(project_c.clone())
                                            .or_default()
                                            .insert(key_c.clone(), serde_json::Value::Bool(!on));
                                        crate::state::save_scene_options(&this.scene_options);
                                        this.send_scene_options(&dir_c, cx);
                                        cx.notify();
                                    },
                                )
                                .into_any_element(),
                            )
                            .into_any_element(),
                    );
                }
                Kind::Number { decimals, .. } => {
                    let pair = (project.clone(), key.to_string());
                    let state = self.scene_opt_sliders.get(&pair)?.clone();
                    let value = current.as_f64().unwrap_or_default();
                    body = body.child(
                        v_flex()
                            .w_full()
                            .gap_1()
                            .child(
                                h_flex()
                                    .w_full()
                                    .gap_2()
                                    .items_center()
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .text_sm()
                                            .text_color(p.text)
                                            .child(crate::i18n::t(label).to_string()),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(p.text_secondary)
                                            .child(number_text(value, decimals)),
                                    ),
                            )
                            .child(self.slider_for(
                                scene_option_slider_id(&project, key),
                                state,
                                p,
                                cx,
                            ))
                            .into_any_element(),
                    );
                }
                Kind::Vector { .. } => {
                    let text = current.as_str().unwrap_or_default().to_string();
                    let key_c = key.to_string();
                    let field_c = text.clone();
                    body = body.child(
                        h_flex()
                            .id(ElementId::Name(format!("sceneopt-vector-{key}").into()))
                            .w_full()
                            .gap_2()
                            .items_center()
                            .px(px(2.))
                            .py(px(2.))
                            .rounded(px(5.))
                            .cursor_pointer()
                            .hover(|s| s.bg(p.hover))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_sm()
                                    .text_color(p.text)
                                    .child(crate::i18n::t(label).to_string()),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(p.text_secondary)
                                    .child(text),
                            )
                            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                this.scene_opt_editing = Some(key_c.clone());
                                this.scene_opt_state.update(cx, |state, cx| {
                                    state.set_value(&field_c, window, cx);
                                });
                                let focus = this.scene_opt_state.read(cx).focus_handle(cx);
                                window.focus(&focus, cx);
                                cx.notify();
                            }))
                            .into_any_element(),
                    );
                }
                Kind::Color { .. } => {
                    let hex = we_props::color_hex(&current);
                    let key_c = key.to_string();
                    let field_c = hex.clone();
                    body = body.child(
                        h_flex()
                            .id(ElementId::Name(format!("sceneopt-color-{key}").into()))
                            .w_full()
                            .gap_2()
                            .items_center()
                            .px(px(2.))
                            .py(px(2.))
                            .rounded(px(5.))
                            .cursor_pointer()
                            .hover(|s| s.bg(p.hover))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_sm()
                                    .text_color(p.text)
                                    .child(crate::i18n::t(label).to_string()),
                            )
                            .child(
                                div()
                                    .w(px(18.))
                                    .h(px(18.))
                                    .rounded(px(4.))
                                    .border_1()
                                    .border_color(p.border)
                                    .bg(crate::ui::properties::we_color(&current, 1.0)),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(p.text_secondary)
                                    .child(hex),
                            )
                            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                this.scene_opt_editing = Some(key_c.clone());
                                this.scene_opt_state.update(cx, |state, cx| {
                                    state.set_value(&field_c, window, cx);
                                });
                                let focus = this.scene_opt_state.read(cx).focus_handle(cx);
                                window.focus(&focus, cx);
                                cx.notify();
                            }))
                            .into_any_element(),
                    );
                }
            }
        }
        Some(Self::settings_card(
            p,
            "Scene options",
            "",
            body.into_any_element(),
        ))
    }

    /// Saves the inline Scene option colour edit into `scene-options.json`
    /// and pushes the scene's options to the live renderer.
    pub(crate) fn commit_scene_option_color(&mut self, typed: &str, cx: &mut Context<Self>) {
        let Some(key) = self.scene_opt_editing.clone() else {
            return;
        };
        let Some(def) = opt_def(&key) else {
            return;
        };
        let value = match def.kind {
            Kind::Color { .. } => we_props::parse_color_input(typed)
                .map(serde_json::Value::String),
            Kind::Vector { .. } => parse_vector_text(typed).map(|v| {
                serde_json::Value::String(format!("{:.5} {:.5} {:.5}", v[0], v[1], v[2]))
            }),
            _ => None,
        };
        let Some(value) = value else {
            return;
        };
        let Some(dir) = self
            .selected
            .and_then(|i| self.videos.get(i))
            .cloned()
            .filter(|v| crate::state::media_kind(v) == "scene" && v.is_dir())
        else {
            return;
        };
        let project = std::fs::canonicalize(&dir)
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|_| dir.to_string_lossy().into_owned());
        self.scene_options
            .entry(project)
            .or_default()
            .insert(key, value);
        crate::state::save_scene_options(&self.scene_options);
        self.scene_opt_editing = None;
        self.send_scene_options(&dir, cx);
        self.toast(crate::i18n::t("Scene option saved"), cx);
        cx.notify();
    }
}
