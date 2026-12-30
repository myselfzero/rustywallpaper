//! Inspector user properties for Wallpaper Engine web and scene projects.
//!
//! Wallpaper Engine's right-hand panel is more than checkboxes and dropdowns:
//! colour swatches, sliders, text fields, headings, coloured hint boxes, images,
//! dividers and collapsible groups all share the ordered property map, and a
//! property can be hidden by a small expression over the other values. This
//! file draws that whole vocabulary from `project.json` instead of flattening
//! the unknown types into a text field.

use gpui_kit::component::slider::{SliderEvent, SliderState, SliderValue};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::path::Path;

use crate::palette::Palette;
use crate::we_props;
use crate::{glyph, Studio};

fn plain_md(text: &str) -> String {
    // The inspector is a narrow panel; cap long third-party descriptions so
    // repeated bracket lookups cannot turn into a quadratic stall.
    let chars: Vec<char> = text.chars().take(4000).collect();
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            '\\' => {
                if let Some(next) = chars.get(i + 1) {
                    out.push(*next);
                    i += 2;
                } else {
                    i += 1;
                }
            }
            '[' => {
                // [label](url) -> label
                if let Some(close) = (i + 1..chars.len()).find(|&j| chars[j] == ']') {
                    if chars.get(close + 1) == Some(&'(') {
                        if let Some(end) = (close + 2..chars.len()).find(|&j| chars[j] == ')') {
                            out.extend(&chars[i + 1..close]);
                            i = end + 1;
                            continue;
                        }
                    }
                }
                out.push('[');
                i += 1;
            }
            '*' => {
                // **bold**, *italic* and the double-star closer
                if chars.get(i + 1) == Some(&'*') {
                    i += 2;
                } else {
                    i += 1;
                }
            }
            '~' => {
                if chars.get(i + 1) == Some(&'~') {
                    i += 2;
                } else {
                    i += 1;
                }
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    out
}

fn rgb_hsla(r: f32, g: f32, b: f32, alpha: f32) -> Hsla {
    let packed = ((r.clamp(0.0, 1.0) * 255.0).round() as u32) << 16
        | ((g.clamp(0.0, 1.0) * 255.0).round() as u32) << 8
        | (b.clamp(0.0, 1.0) * 255.0).round() as u32;
    let mut color: Hsla = rgb(packed).into();
    color.a = alpha;
    color
}

pub(crate) fn we_color(value: &serde_json::Value, alpha: f32) -> Hsla {
    let (r, g, b) = we_props::color_rgb(value).unwrap_or((0.0, 0.0, 0.0));
    rgb_hsla(r, g, b, alpha)
}

/// Stable non-zero slider id for a property, separate from the inspector's
/// fixed sliders (0..15). Keeps keyboard focus and painted width keyed to the
/// property rather than whichever row happened to render first.
fn property_slider_id(project: &str, name: &str) -> usize {
    let mut hash = 0xcbf29ce484222325usize;
    for byte in project.bytes().chain([0]).chain(name.bytes()) {
        hash ^= byte as usize;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    1024 + hash % 1_000_000_000
}

fn alert_colors(kind: &str, p: &Palette) -> Option<Hsla> {
    let base = match kind {
        "success" => {
            if p.dark {
                rgb_hsla(0.29, 0.87, 0.50, 1.0)
            } else {
                rgb_hsla(0.09, 0.53, 0.24, 1.0)
            }
        }
        "info" => {
            if p.dark {
                rgb_hsla(0.38, 0.65, 0.98, 1.0)
            } else {
                rgb_hsla(0.13, 0.39, 0.78, 1.0)
            }
        }
        "warning" => {
            if p.dark {
                rgb_hsla(0.98, 0.75, 0.29, 1.0)
            } else {
                rgb_hsla(0.70, 0.44, 0.05, 1.0)
            }
        }
        "danger" => p.danger,
        _ => return None,
    };
    Some(base)
}

struct PropContext<'a> {
    project: &'a str,
    dir: &'a Path,
    overrides: &'a serde_json::Map<String, serde_json::Value>,
    values: &'a serde_json::Map<String, serde_json::Value>,
}

impl Studio {
    /// Coalesces slider changes so the engine is rebuilt once the user pauses
    /// or lets go, not on every pointer tick.
    fn queue_web_prop_send(&mut self, dir: std::path::PathBuf, cx: &mut Context<Self>) {
        self.web_prop_send_gen = self.web_prop_send_gen.wrapping_add(1);
        let generation = self.web_prop_send_gen;
        self.web_prop_send_later = Some(dir);
        cx.spawn(async move |this, cx| {
            let _ = cx
                .background_executor()
                .timer(std::time::Duration::from_millis(140))
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.web_prop_send_gen == generation {
                    if let Some(dir) = this.web_prop_send_later.take() {
                        // The selection can move while the slider is settling.
                        // Sending this directory's map to the new wallpaper
                        // would feed it another project's property names.
                        let still_selected = this
                            .selected
                            .and_then(|i| this.videos.get(i))
                            .is_some_and(|current| current == &dir);
                        if still_selected {
                            this.web_prop_send = Some(dir);
                            cx.notify();
                        }
                    }
                }
            });
        })
        .detach();
    }

    /// Creates a slider entity for each numeric property of the selected web
    /// or scene wallpaper. Called before rendering; existing sliders stay so
    /// their values survive re-renders.
    pub(crate) fn ensure_web_prop_sliders(&mut self, cx: &mut Context<Self>) {
        let Some(dir) = self
            .selected
            .and_then(|i| self.videos.get(i))
            .cloned()
            .filter(|v| matches!(crate::state::media_kind(v), "web" | "scene") && v.is_dir())
        else {
            return;
        };
        let project = std::fs::canonicalize(&dir)
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|_| dir.to_string_lossy().into_owned());
        let overrides = self.web_props.get(&project).cloned().unwrap_or_default();
        for (name, def) in crate::state::web_property_defs(&dir) {
            if def.get("type").and_then(|v| v.as_str()) != Some("slider") {
                continue;
            }
            if self
                .web_prop_sliders
                .contains_key(&(project.clone(), name.clone()))
            {
                continue;
            }
            let min = def.get("min").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let max = def.get("max").and_then(|v| v.as_f64()).unwrap_or(100.0);
            let max = if max > min { max } else { min + 100.0 };
            let step = we_props::slider_step(&def);
            let start = overrides
                .get(&name)
                .and_then(|v| v.as_f64())
                .or_else(|| def.get("value").and_then(|v| v.as_f64()))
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
            let name_c = name.clone();
            let dir_c = dir.clone();
            cx.subscribe(&slider, move |this, _, ev: &SliderEvent, cx| {
                let value = match ev {
                    SliderEvent::Change(SliderValue::Single(v))
                    | SliderEvent::Release(SliderValue::Single(v)) => *v as f64,
                    _ => return,
                };
                this.web_props
                    .entry(project_c.clone())
                    .or_default()
                    .insert(name_c.clone(), serde_json::json!(value));
                match ev {
                    SliderEvent::Change(SliderValue::Single(_)) => {
                        this.queue_web_prop_send(dir_c.clone(), cx);
                    }
                    SliderEvent::Release(SliderValue::Single(_)) => {
                        crate::state::save_web_props(&this.web_props);
                        this.web_prop_send_later = None;
                        this.web_prop_send_gen = this.web_prop_send_gen.wrapping_add(1);
                        this.send_web_props(&dir_c, cx);
                    }
                    _ => return,
                }
                cx.notify();
            })
            .detach();
            self.web_prop_sliders
                .insert((project.clone(), name), slider);
        }
    }

    /// The Properties SettingsCard for the selected web/scene wallpaper, or
    /// `None` when it has no user properties.
    pub(crate) fn wallpaper_properties_card(
        &self,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let dir = self
            .selected
            .and_then(|i| self.videos.get(i))
            .cloned()
            .filter(|v| matches!(crate::state::media_kind(v), "web" | "scene") && v.is_dir())?;
        let defs = crate::state::web_property_defs(&dir);
        if defs.is_empty() {
            return None;
        }
        let project = std::fs::canonicalize(&dir)
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|_| dir.to_string_lossy().into_owned());
        let overrides = self.web_props.get(&project).cloned().unwrap_or_default();
        let mut values = serde_json::Map::new();
        for (name, def) in &defs {
            let kind = def.get("type").and_then(|v| v.as_str()).unwrap_or("");
            if !we_props::is_value_type(kind) {
                continue;
            }
            let value = overrides
                .get(name)
                .or_else(|| def.get("value"))
                .cloned()
                .unwrap_or(serde_json::Value::Null);
            values.insert(name.clone(), value);
        }
        let ctx = PropContext {
            project: &project,
            dir: &dir,
            overrides: &overrides,
            values: &values,
        };
        let mut body = v_flex().w_full().gap_2();
        if let Some(editing) = self.web_prop_editing.clone() {
            if let Some((_, def)) = defs.iter().find(|(n, _)| *n == editing) {
                let label = def
                    .get("text")
                    .and_then(|t| t.as_str())
                    .map(plain_md)
                    .unwrap_or_else(|| editing.clone());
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
                                    &[("label", label)],
                                )),
                        )
                        .child(self.pref_field(p, "web-prop-field", self.web_prop_state.clone())),
                );
            }
        }
        let rows = self.property_rows(&defs, 0, defs.len(), p, cx, &ctx);
        body = body.children(rows);
        Some(Self::settings_card(
            p,
            "Properties",
            "",
            body.into_any_element(),
        ))
    }

    fn property_rows(
        &self,
        defs: &[(String, serde_json::Value)],
        start: usize,
        end: usize,
        p: &Palette,
        cx: &mut Context<Self>,
        ctx: &PropContext,
    ) -> Vec<AnyElement> {
        let mut rows = Vec::new();
        let mut i = start;
        while i < end {
            let (name, def) = &defs[i];
            if we_props::is_internal_property(name) {
                i += 1;
                continue;
            }
            let kind = def.get("type").and_then(|v| v.as_str()).unwrap_or("");
            if kind == "groupend" {
                i += 1;
                continue;
            }
            if kind == "group" {
                let mut close = i + 1;
                while close < end {
                    let next_kind = defs[close]
                        .1
                        .get("type")
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    if next_kind == "group" || next_kind == "groupend" {
                        break;
                    }
                    close += 1;
                }
                if we_props::condition_visible(def, ctx.values) {
                    let group_key = (ctx.project.to_string(), name.clone());
                    let open = self.web_prop_groups_open.contains(&group_key);
                    let label = def
                        .get("text")
                        .and_then(|v| v.as_str())
                        .map(plain_md)
                        .unwrap_or_else(|| name.clone());
                    let group_key_click = group_key.clone();
                    let header = h_flex()
                        .id(("we-group", i))
                        .w_full()
                        .gap_2()
                        .items_center()
                        .py_1()
                        .cursor_pointer()
                        .rounded(px(5.))
                        .hover(|s| s.bg(p.hover))
                        .child(glyph(
                            if open { '\u{E70E}' } else { '\u{E70D}' },
                            10.,
                            p.text_secondary,
                        ))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_sm()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(p.text)
                                .child(label),
                        )
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            if !this.web_prop_groups_open.remove(&group_key_click) {
                                this.web_prop_groups_open.insert(group_key_click.clone());
                            }
                            cx.notify();
                        }));
                    let mut group = v_flex().w_full().gap_2().child(header);
                    if open {
                        let children = self.property_rows(defs, i + 1, close, p, cx, ctx);
                        group = group.child(
                            v_flex()
                                .w_full()
                                .gap_2()
                                .p(px(8.))
                                .rounded(px(6.))
                                .bg(p.content_bg)
                                .border_1()
                                .border_color(p.border)
                                .children(children),
                        );
                    }
                    rows.push(group.into_any_element());
                }
                i = if close < end
                    && defs[close]
                        .1
                        .get("type")
                        .and_then(|v| v.as_str())
                        == Some("groupend")
                {
                    close + 1
                } else {
                    close
                };
                continue;
            }
            if we_props::condition_visible(def, ctx.values) {
                if let Some(row) = self.property_entry(i, name, def, p, cx, ctx) {
                    rows.push(row);
                }
            }
            i += 1;
        }
        rows
    }

    fn property_entry(
        &self,
        idx: usize,
        name: &str,
        def: &serde_json::Value,
        p: &Palette,
        cx: &mut Context<Self>,
        ctx: &PropContext,
    ) -> Option<AnyElement> {
        let kind = def.get("type").and_then(|v| v.as_str()).unwrap_or("");
        let label = def
            .get("text")
            .and_then(|v| v.as_str())
            .map(plain_md)
            .unwrap_or_else(|| name.to_string());
        let current = ctx
            .overrides
            .get(name)
            .or_else(|| def.get("value"))
            .cloned()
            .unwrap_or(serde_json::Value::Null);
        let key_c = ctx.project.to_string();
        let name_c = name.to_string();
        let dir_c = ctx.dir.to_path_buf();

        match kind {
            "title" => Some(
                div()
                    .w_full()
                    .pt_1()
                    .text_sm()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(p.text)
                    .child(label)
                    .into_any_element(),
            ),
            "text" => {
                let alert = def
                    .get("alerttype")
                    .and_then(|v| v.as_str())
                    .unwrap_or("none");
                let body = plain_md(def.get("text").and_then(|v| v.as_str()).unwrap_or(""));
                if let Some(color) = alert_colors(alert, p) {
                    Some(
                        div()
                            .w_full()
                            .px_2p5()
                            .py_2()
                            .rounded(px(6.))
                            .border_1()
                            .border_color(Hsla { a: 0.38, ..color })
                            .bg(Hsla { a: 0.10, ..color })
                            .text_xs()
                            .text_color(p.text)
                            .child(body)
                            .into_any_element(),
                    )
                } else {
                    Some(
                        div()
                            .w_full()
                            .text_xs()
                            .text_color(p.text_secondary)
                            .child(body)
                            .into_any_element(),
                    )
                }
            }
            "image" => {
                let rel = def.get("image").and_then(|v| v.as_str())?;
                let path = ctx.dir.join(rel);
                if !path.is_file() {
                    return None;
                }
                let align = def
                    .get("alignment")
                    .and_then(|v| v.as_str())
                    .unwrap_or("center");
                let box_h = if align == "fit" { 84. } else { 64. };
                // The image's own aspect ratio can win over an explicit height
                // for square sources, so the fixed box is the parent and the
                // image fills it under `Contain`.
                let image = div()
                    .w_full()
                    .h(px(box_h))
                    .flex()
                    .items_center()
                    .justify_center()
                    .overflow_hidden()
                    .child(
                        img(path)
                            .size_full()
                            .object_fit(ObjectFit::Contain),
                    )
                    .into_any_element();
                if let Some(url) = def
                    .get("url")
                    .and_then(|v| v.as_str())
                    .filter(|u| !u.is_empty())
                {
                    let url = url.to_string();
                    let link = url.clone();
                    Some(
                        div()
                            .id(("we-image", idx))
                            .w_full()
                            .cursor_pointer()
                            .rounded(px(6.))
                            .hover(|s| s.opacity(0.85))
                            .child(image)
                            .on_click(cx.listener(move |_, _: &ClickEvent, _, _| {
                                Studio::open_url(&link);
                            }))
                            .into_any_element(),
                    )
                } else {
                    Some(image)
                }
            }
            "divider" => {
                let style = def
                    .get("style")
                    .and_then(|v| v.as_str())
                    .unwrap_or("fade");
                let base = if let Some(color) = def.get("color") {
                    we_color(color, 0.92)
                } else if let Some(hue) = def.get("hue").and_then(|v| v.as_f64()) {
                    Hsla {
                        // `hue` is a 0..1 turn, which is also GPUI's Hsla range.
                        h: hue.clamp(0.0, 1.0) as f32,
                        s: 0.70,
                        l: 0.58,
                        a: 0.92,
                    }
                } else {
                    p.divider
                };
                // Wallpaper Engine falls back to the fade rule for a style it
                // does not know, so only the explicitly drawn styles opt out.
                let fade = matches!(
                    style,
                    "fade"
                        | "longhue"
                        | "shimmer"
                        | "pulse"
                        | "phase"
                        | "harmonicdrift"
                        | "counter"
                        | "stream"
                        | "flow"
                        | "wave"
                        | "ripple"
                        | "warp"
                        | "blendshift"
                        | "multiply"
                        | "clusterslide"
                        | "spread"
                ) || !matches!(
                    style,
                    "dots" | "notch" | "groove" | "ants" | "hatch" | "sonar"
                );
                let line = if fade {
                    div()
                        .w_full()
                        .h(px(1.5))
                        .rounded_full()
                        .bg(linear_gradient(
                            90.,
                            linear_color_stop(base, 0.),
                            linear_color_stop(Hsla { a: 0.0, ..base }, 1.),
                        ))
                        .into_any_element()
                } else if style == "dots" {
                    let mut dots = h_flex().w_full().justify_between();
                    for _ in 0..28 {
                        dots = dots.child(div().size(px(2.5)).rounded_full().bg(base));
                    }
                    dots.into_any_element()
                } else if matches!(style, "notch" | "groove" | "ants" | "hatch" | "sonar") {
                    let mut dashes = h_flex().w_full().gap_2();
                    for _ in 0..14 {
                        dashes = dashes.child(div().flex_1().h(px(1.)).rounded_full().bg(base));
                    }
                    dashes.into_any_element()
                } else {
                    div()
                        .w_full()
                        .h(px(1.))
                        .rounded_full()
                        .bg(base)
                        .into_any_element()
                };
                Some(
                    div()
                        .w_full()
                        .py_1()
                        .child(line)
                        .into_any_element(),
                )
            }
            "bool" => {
                let on = current.as_bool().unwrap_or(false);
                Some(
                    h_flex()
                        .w_full()
                        .gap_2()
                        .items_center()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_sm()
                                .text_color(p.text)
                                .child(label),
                        )
                        .child(
                            self.switch_control(
                                p,
                                ElementId::Name(format!("webprop-bool-{name}").into()),
                                on,
                                cx,
                                move |this, cx| {
                                    this.web_props
                                        .entry(key_c.clone())
                                        .or_default()
                                        .insert(name_c.clone(), serde_json::Value::Bool(!on));
                                    crate::state::save_web_props(&this.web_props);
                                    this.send_web_props(&dir_c, cx);
                                    cx.notify();
                                },
                            )
                            .into_any_element(),
                        )
                        .into_any_element(),
                )
            }
            "color" => {
                let hex = we_props::color_hex(&current);
                let name_c = name.to_string();
                let field_c = hex.clone();
                Some(
                    h_flex()
                        .id(("webprop-color", idx))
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
                                .child(label),
                        )
                        .child(
                            div()
                                .w(px(18.))
                                .h(px(18.))
                                .rounded(px(4.))
                                .border_1()
                                .border_color(p.border)
                                .bg(we_color(&current, 1.0)),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(p.text_secondary)
                                .child(hex),
                        )
                        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                            this.web_prop_editing = Some(name_c.clone());
                            this.web_prop_state.update(cx, |state, cx| {
                                state.set_value(&field_c, window, cx);
                            });
                            let focus = this.web_prop_state.read(cx).focus_handle(cx);
                            window.focus(&focus, cx);
                            cx.notify();
                        }))
                        .into_any_element(),
                )
            }
            "slider" => {
                let pair = (ctx.project.to_string(), name.to_string());
                let state = self.web_prop_sliders.get(&pair)?.clone();
                let min = def.get("min").and_then(|v| v.as_f64()).unwrap_or(0.0);
                let max = def.get("max").and_then(|v| v.as_f64()).unwrap_or(100.0);
                let max = if max > min { max } else { min + 100.0 };
                let value = current
                    .as_f64()
                    .or_else(|| def.get("value").and_then(|v| v.as_f64()))
                    .unwrap_or(min)
                    .clamp(min, max);
                let label = label;
                Some(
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
                                        .child(label),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(p.text_secondary)
                                        .child(we_props::slider_text(value, def)),
                                ),
                        )
                        .child(self.slider_for(
                            property_slider_id(ctx.project, name),
                            state,
                            p,
                            cx,
                        ))
                        .into_any_element(),
                )
            }
            "combo" => {
                let options: Vec<(String, String)> = def
                    .get("options")
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|o| {
                                let value = o.get("value")?.as_str()?.to_string();
                                let label = o
                                    .get("label")
                                    .and_then(|l| l.as_str())
                                    .unwrap_or(&value)
                                    .to_string();
                                Some((value, label))
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                if options.is_empty() {
                    return None;
                }
                let current_str = current.as_str().unwrap_or("").to_string();
                let current_label = options
                    .iter()
                    .find(|(v, _)| *v == current_str)
                    .map(|(_, l)| l.clone())
                    .unwrap_or_else(|| current_str.clone());
                let pair = (ctx.project.to_string(), name.to_string());
                let open = self.web_prop_combo_open.as_ref() == Some(&pair);
                let pair_toggle = pair.clone();
                let mut column = v_flex().w_full().gap_1().child(
                    div()
                        .w_full()
                        .text_sm()
                        .text_color(p.text)
                        .child(label),
                );
                column = column.child(
                    h_flex()
                        .id(("webprop-combo", idx))
                        .w_full()
                        .h(px(30.))
                        .px_2()
                        .gap_2()
                        .rounded(px(6.))
                        .border_1()
                        .border_color(if open { p.accent } else { p.border })
                        .bg(p.content_bg)
                        .items_center()
                        .cursor_pointer()
                        .hover(|s| s.bg(p.tile_hover))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_sm()
                                .text_color(p.text)
                                .child(current_label),
                        )
                        .child(glyph(
                            if open { '\u{E70E}' } else { '\u{E70D}' },
                            10.,
                            p.text_secondary,
                        ))
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.web_prop_combo_open = if this.web_prop_combo_open.as_ref()
                                == Some(&pair_toggle)
                            {
                                None
                            } else {
                                Some(pair_toggle.clone())
                            };
                            cx.notify();
                        })),
                );
                if open {
                    for (value, option_label) in options {
                        let selected = value == current_str;
                        let key_c = ctx.project.to_string();
                        let name_c = name.to_string();
                        let dir_c = ctx.dir.to_path_buf();
                        let value_c = value.clone();
                        column = column.child(
                            h_flex()
                                .id(format!("webprop-combo-option-{name}-{value}"))
                                .w_full()
                                .px_2()
                                .py_1()
                                .rounded(px(5.))
                                .gap_2()
                                .items_center()
                                .cursor_pointer()
                                .when(selected, |d| d.bg(p.selection))
                                .hover(|s| s.bg(p.hover))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_sm()
                                        .text_color(if selected {
                                            p.accent_text
                                        } else {
                                            p.text
                                        })
                                        .child(option_label),
                                )
                                .when(selected, |d| {
                                    d.child(glyph('\u{E73E}', 11., p.accent_text))
                                })
                                .on_click(cx.listener(
                                    move |this, _: &ClickEvent, _, cx| {
                                        this.web_props
                                            .entry(key_c.clone())
                                            .or_default()
                                            .insert(
                                                name_c.clone(),
                                                serde_json::Value::String(value_c.clone()),
                                            );
                                        crate::state::save_web_props(&this.web_props);
                                        this.web_prop_combo_open = None;
                                        this.send_web_props(&dir_c, cx);
                                        cx.notify();
                                    },
                                )),
                        );
                    }
                }
                Some(column.into_any_element())
            }
            _ => {
                // textinput, scenetexture, usershortcut, file and directory
                // all carry a string; the shared inline field edits it.
                let value_txt = match &current {
                    serde_json::Value::String(s) if !s.is_empty() => s.clone(),
                    serde_json::Value::String(_) | serde_json::Value::Null => "-".to_string(),
                    other => other.to_string(),
                };
                let field_init = match &current {
                    serde_json::Value::String(s) => s.clone(),
                    _ => value_txt.clone(),
                };
                let name_c = name.to_string();
                Some(
                    h_flex()
                        .id(("webprop", idx))
                        .w_full()
                        .gap_2()
                        .items_center()
                        .px(px(2.))
                        .py(px(1.))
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
                                .child(label),
                        )
                        .child(
                            div()
                                .max_w(px(150.))
                                .min_w_0()
                                .truncate()
                                .text_xs()
                                .text_color(p.text_secondary)
                                .child(value_txt),
                        )
                        .child(glyph('\u{E70F}', 11., p.text_secondary))
                        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                            this.web_prop_editing = Some(name_c.clone());
                            this.web_prop_state.update(cx, |state, cx| {
                                state.set_value(&field_init, window, cx);
                            });
                            let focus = this.web_prop_state.read(cx).focus_handle(cx);
                            window.focus(&focus, cx);
                            cx.notify();
                        }))
                        .into_any_element(),
                )
            }
        }
    }
}