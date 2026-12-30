//! Inspector pane: the Fluent SettingsCard stack (Playback/Adjust).
//! Per-wallpaper look only (fit, speed, colour); display targeting
//! and layout live on the Displays page, links on Preferences.
//! Extracted from studio.rs during the foundation split — methods
//! stay on `Studio`; only the file moved.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::slider::SliderValue;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::time::Duration;

use crate::fit::Fit;
use crate::layout;
use crate::motion;
use crate::palette::Palette;
use crate::Studio;

impl Studio {
pub(crate) fn settings_card(p: &Palette, title: &str, desc: &str, control: AnyElement) -> AnyElement {
    // Entrance (rustyfiles settings-card choreography): 160 ms fade + rise
    // on mount, keyed by title so re-renders don't replay it. GPUI renders
    // the end state when reduce-motion is set (our AnimPref gate), so this
    // is unconditional here.
    let card = v_flex()
        .relative()
        .w_full()
        .px_4()
        .pt_3()
        .pb_3()
        .gap_2()
        .rounded(px(8.))
        .bg(p.tile_bg)
        .border_1()
        .border_color(p.border)
        .hover(|s| s.bg(p.tile_hover))
        .when(p.liquid, |d| {
            // Glass chrome: depth shadow + a specular wash falling from the
            // top edge (Whatnot/RF glass look: light catches the upper
            // surface). Over Mica the flat card is right.
            d.shadow_lg()
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .right_0()
                        .h(px(28.))
                        .rounded_t(px(8.))
                        .bg(linear_gradient(
                            180.,
                            linear_color_stop(Hsla { a: 0.07, ..p.text }, 0.),
                            linear_color_stop(Hsla { a: 0.0, ..p.text }, 1.),
                        )),
                )
        })
        .child(
            // edge light: rustyfiles cards catch light on their top edge;
            // a 1 px inset strip at low alpha reads as that bevel without
            // a second material pass.
            div()
                .absolute()
                .top(px(1.))
                .left(px(8.))
                .right(px(8.))
                .h(px(1.))
                .rounded_full()
                .bg(Hsla { a: 0.10, ..p.text }),
        )
        .child(
            v_flex()
                .w_full()
                .gap_0p5()
                .text_sm()
                .text_color(p.text)
                .child(crate::i18n::t(title).to_string())
                .child(
                    div()
                        .text_xs()
                        .text_color(p.text_secondary)
                        .child(crate::i18n::t(desc).to_string()),
                ),
        )
        .child(h_flex().w_full().justify_end().child(control));
    div()
        .child(card)
        .with_animation(
            ("card-in", Self::title_hash(title)),
            Animation::new(Duration::from_millis(160)).with_easing(motion::ease_out_quint()),
            |el, t| el.opacity(t).mt(px(6.0 * (1.0 - t))),
        )
        .into_any_element()
}

    /// Stable small hash of a card title, for animation element ids.
    fn title_hash(title: &str) -> usize {
        title.bytes().fold(0usize, |h, b| h.wrapping_mul(31).wrapping_add(b as usize))
    }

/// Section heading inside the inspector body (small, semibold, above its cards).
fn settings_section(p: &Palette, title: &str) -> AnyElement {
    div()
        .pt_5()
        .pb_1()
        .text_sm()
        .text_color(p.text)
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .child(crate::i18n::t(title).to_string())
        .into_any_element()
}

/// One segment of a segmented control (no colour from the kit's Button):
/// chosen = raised card fill (rustyfiles' `prompt::segmented`), idle =
/// quiet with a hover wash.
fn segment(p: &Palette, id: impl Into<ElementId>, label: &str, on: bool, cx: &mut Context<Self>, pick: impl Fn(&mut Self, &mut Context<Self>) + 'static) -> AnyElement {
    let mut seg = div()
        .id(id)
        .flex_1()
        .h(px(28.))
        .rounded(px(4.))
        .border_1()
        .border_color(hsla(0., 0., 0., 0.))
        .flex()
        .items_center()
        .justify_center()
        .text_sm()
        .cursor_pointer()
        .focus_visible(|s| s.border_color(Hsla { a: 0.85, ..p.accent }));
    if on {
        seg = seg
            .bg(p.accent)
            .shadow_sm()
            .font_weight(gpui::FontWeight::MEDIUM)
            .text_color(p.accent_text);
    } else {
        seg = seg
            .text_color(p.text_secondary)
            .hover(|s| s.bg(p.hover))
            .active(|s| s.bg(p.pressed));
    }
    let out = seg.child(crate::i18n::t(label).to_string())
        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| pick(this, cx)));
    if on {
        out.with_animation(
            format!("seg-in-{}", label),
            Animation::new(Duration::from_millis(motion::GLIDE_MS))
                .with_easing(motion::ease_out_quint()),
            |el, t| el.opacity(0.35 + 0.65 * t),
        )
        .into_any_element()
    } else {
        out.into_any_element()
    }
}

/// Fit as four icon segments: the picture frame (outer box) with the
/// wallpaper's shape inside it (inner box) — fill = image overflows the
/// frame, fit = fully inside, stretch = fills exactly, center = centred
/// native size. Drawn divs, not glyphs: no font icon says "fill" clearly.
fn fit_segment(p: &Palette, kind: Fit, on: bool, label: &str, cx: &mut Context<Self>) -> AnyElement {
    let inner = if on { p.accent_text } else { p.accent };
    let inner = match kind {
        // frame 14x9; fill image 16x11 (overflows), fit 10x6, stretch 14x9 exact, center 9x6
        Fit::Fill => div().w(px(16.)).h(px(11.)).rounded(px(1.)).bg(inner),
        Fit::Fit => div().w(px(10.)).h(px(6.)).rounded(px(1.)).bg(inner),
        Fit::Stretch => div().w(px(14.)).h(px(9.)).rounded(px(1.)).bg(inner),
        Fit::Center => div().w(px(9.)).h(px(6.)).rounded(px(1.)).bg(inner),
    };
    div()
        .id(ElementId::Name(format!("fitseg-{label}").into()))
        .flex_1()
        .h(px(28.))
        .rounded(px(4.))
        .border_1()
        .border_color(hsla(0., 0., 0., 0.))
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap_0p5()
        .cursor_pointer()
        .when(on, |d| d.bg(p.accent).shadow_sm())
        .when(!on, |d| d.hover(|s| s.bg(p.hover)))
        .child(
            div()
                .w(px(14.))
                .h(px(9.))
                .border_1()
                .border_color(if on { p.accent_text } else { p.text_tertiary })
                .flex()
                .items_center()
                .justify_center()
                .overflow_hidden()
                .child(inner),
        )
        .child(
            div()
                .text_xs()
                .text_color(if on { p.accent_text } else { p.text_secondary })
                .child(crate::i18n::t(label).to_string()),
        )
        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
            this.fit = kind;
            cx.notify();
        }))
        .into_any_element()
}

/// The inspector's Playback / Adjust tabs as Fluent SettingsCards.
pub(crate) fn inspector_cards(&self, p: &Palette, cx: &mut Context<Self>) -> Vec<AnyElement> {
    let mut out: Vec<AnyElement> = Vec::new();
    if self.inspector_tab == layout::INSPECTOR_TAB_PLAYBACK {
        // ---- Display ----
        // Target / Monitor mode used to live here as drawer popups.
        // They duplicated the Displays page (two homes for one
        // decision); the inspector now keeps only what describes
        // this wallpaper: fit, speed, colour.
        // Web and scene wallpapers fill their surface; the engine ignores
        // fit for them, so the control would lie — hide it.
        let sel_kind = self
            .selected
            .and_then(|i| self.videos.get(i))
            .map(|v| crate::state::media_kind(v))
            .unwrap_or("");
        let sel_is_web = matches!(sel_kind, "web" | "scene");
        let sel_is_scene = sel_kind == "scene";
        if !sel_is_web {
            out.push(Self::settings_card(
                p,
                "Fit",
                "",
                h_flex()
                    .w_full()
                    .p(px(2.))
                    .gap(px(2.))
                    .rounded(px(6.))
                    .bg(p.content_bg)
                    .border_1()
                    .border_color(p.border)
                    .children([
                        Self::fit_segment(p, Fit::Fill, self.fit == Fit::Fill, "Fill", cx),
                        Self::fit_segment(p, Fit::Fit, self.fit == Fit::Fit, "Fit", cx),
                        Self::fit_segment(
                            p,
                            Fit::Stretch,
                            self.fit == Fit::Stretch,
                            "Stretch",
                            cx,
                        ),
                        Self::fit_segment(p, Fit::Center, self.fit == Fit::Center, "Center", cx),
                    ])
                    .into_any_element(),
            ));
        }
        if sel_is_scene {
            let cur = self.settings.render_scale_pct;
            out.push(Self::settings_card(
                p,
                "Render size",
                "",
                h_flex()
                    .w_full()
                    .p(px(2.))
                    .gap(px(2.))
                    .rounded(px(6.))
                    .bg(p.content_bg)
                    .border_1()
                    .border_color(p.border)
                    .children(
                        [(50u32, "50%"), (75, "75%"), (85, "85%"), (100, "100%")]
                            .into_iter()
                            .map(|(pct, label)| {
                                Self::segment(
                                    p,
                                    ElementId::Name(format!("insp-scale-{pct}").into()),
                                    label,
                                    cur == pct,
                                    cx,
                                    move |this, cx| {
                                        if this.settings.render_scale_pct != pct {
                                            this.settings.render_scale_pct = pct;
                                            crate::state::save_settings(&this.settings);
                                            this.send_engine_settings(cx);
                                            cx.notify();
                                        }
                                    },
                                )
                            }),
                    )
                    .into_any_element(),
            ));
        }
        if let Some(card) = self.wallpaper_properties_card(p, cx) {
            out.push(card);
        }
        if let Some(card) = self.scene_options_card(p, cx) {
            out.push(card);
        }
        // ---- Workshop details (Steam Workshop items already on this PC) ----
        if let Some(path) = self.selected.and_then(|i| self.videos.get(i)).cloned()
            && let Some(id) = crate::workshop_meta::workshop_id_for_path(&path)
        {
            let meta = self.workshop_meta.items.get(&id);
            let mut body = v_flex().w_full().gap_2();
            if let Some(item) = meta {
                let mut chips = h_flex().w_full().flex_wrap().gap_1().items_center();
                if item.is_removed() {
                    chips = chips.child(
                        div()
                            .px(px(7.))
                            .py(px(2.))
                            .rounded(px(4.))
                            .border_1()
                            .border_color(Hsla {
                                h: 0.0,
                                s: 0.78,
                                l: 0.62,
                                a: 0.55,
                            })
                            .text_xs()
                            .text_color(Hsla {
                                h: 0.0,
                                s: 0.78,
                                l: 0.64,
                                a: 1.0,
                            })
                            .child(crate::i18n::t("Removed from Workshop").to_string()),
                    );
                } else if item.has_update() {
                    chips = chips.child(
                        div()
                            .px(px(7.))
                            .py(px(2.))
                            .rounded(px(4.))
                            .border_1()
                            .border_color(Hsla {
                                a: 0.45,
                                ..p.accent
                            })
                            .text_xs()
                            .text_color(p.accent)
                            .child(crate::i18n::t("Update available").to_string()),
                    );
                }
                body = body.child(chips);

                let creator = item
                    .creator_id
                    .as_deref()
                    .and_then(|creator_id| self.workshop_meta.creator_name(creator_id))
                    .map(str::to_string)
                    .unwrap_or_else(|| crate::i18n::t("Unknown creator").to_string());
                body = body.child(
                    h_flex()
                        .w_full()
                        .gap_2()
                        .items_start()
                        .child(
                            div()
                                .w(px(56.))
                                .flex_none()
                                .text_xs()
                                .text_color(p.text_secondary)
                                .child(crate::i18n::t("Creator").to_string()),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_xs()
                                .text_color(p.text)
                                .child(creator),
                        ),
                );
                if let Some(updated) = item.time_updated {
                    body = body.child(
                        div()
                            .w_full()
                            .text_xs()
                            .text_color(p.text_secondary)
                            .child(crate::i18n::tf(
                                "Updated {date}",
                                &[("date", crate::workshop_meta::format_date(updated))],
                            )),
                    );
                }
                if !item.tags.is_empty() {
                    body = body.child(
                        div()
                            .w_full()
                            .text_xs()
                            .text_color(p.text_secondary)
                            .child(crate::i18n::t("Tags").to_string()),
                    );
                    let mut tag_rows = h_flex().w_full().flex_wrap().gap_1();
                    for tag in &item.tags {
                        tag_rows = tag_rows.child(
                            div()
                                .px(px(6.))
                                .py(px(1.))
                                .rounded(px(4.))
                                .border_1()
                                .border_color(p.border)
                                .bg(p.hover)
                                .text_xs()
                                .text_color(p.text)
                                .child(tag.clone()),
                        );
                    }
                    body = body.child(tag_rows);
                }
            }
            let label = if self.workshop_fetching {
                crate::i18n::t("Fetching Workshop details…").to_string()
            } else if meta.is_some() {
                crate::i18n::t("Refresh Workshop details").to_string()
            } else {
                crate::i18n::t("Fetch Workshop details").to_string()
            };
            let button = if self.workshop_fetching {
                div()
                    .h(px(32.))
                    .px_4()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(6.))
                    .bg(p.hover)
                    .text_sm()
                    .text_color(p.text_secondary)
                    .child(label)
                    .into_any_element()
            } else {
                self.card_button(&p, "insp-workshop-fetch", label, cx, |this, cx| {
                    this.fetch_workshop_details(true, cx);
                })
            };
            out.push(Self::settings_card(
                p,
                "Workshop details",
                crate::i18n::t("Shows public Workshop tags, creator, update and removal status for items already on this PC. Nothing is downloaded."),
                v_flex().w_full().gap_2().child(body).child(button).into_any_element(),
            ));
        }
        // ---- Motion ----
        out.push(Self::settings_section(p, "Motion"));
        out.push(Self::settings_card(
            p,
            crate::i18n::t("Playback speed"),
            "",
            h_flex()
                .w_full()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .w(px(40.))
                        .flex_none()
                        .text_xs()
                        .text_color(p.text_secondary)
                        .child(format!("{:.2}×", self.settings.speed)),
                )
                .child(div().flex_1().min_w_0().child(self.slider_for(0, self.speed_slider.clone(), &p, cx)))
                .child(
                    div()
                        .id("speed-reset")
                        .w(px(28.))
                        .h(px(28.))
                        .rounded(px(6.))
                        .border_1()
                        .border_color(p.border)
                        .bg(p.tile_bg)
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_xs()
                        .text_color(p.text_secondary)
                        .hover(|s| s.bg(p.tile_hover))
                        .child("1×")
                        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                            this.settings.speed = 1.0;
                            this.speed_slider.update(cx, |st, cx| {
                                st.set_value(SliderValue::Single(1.0), window, cx)
                            });
                            cx.notify();
                        })),
                )
                .into_any_element(),
        ));
    } else {
        // ---- Adjust ----
        out.push(Self::settings_section(p, "Color"));
        let names = ["Brightness", "Contrast", "Saturation", "Hue", "Sharpness"];
        for i in 0..5usize {
            let v = self.settings.visual[i];
            out.push(Self::settings_card(
                p,
                names[i],
                "",
                h_flex()
                    .w_full()
                    .items_center()
                    .gap_2()
                    .child(self.slider_for(1 + i, self.visual_sliders[i].clone(), &p, cx))
                    .child(
                        div()
                            .w(px(36.))
                            .flex_none()
                            .text_xs()
                            .text_color(p.text_secondary)
                            .child(format!("{v:.0}")),
                    )
                    .into_any_element(),
            ));
        }
        out.push(
            div()
                .pt_2()
                .child(
                    Button::new("adjust-reset")
                        .label(crate::i18n::t("Reset adjustment"))
                        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                            this.settings.visual = [0.0; 5];
                            for (i, st) in this.visual_sliders.iter().enumerate() {
                                let _ = i;
                                st.update(cx, |st, cx| {
                                    st.set_value(SliderValue::Single(0.0), window, cx)
                                });
                            }
                            cx.notify();
                        })),
                )
                .into_any_element(),
        );
    }
    out
}
}
