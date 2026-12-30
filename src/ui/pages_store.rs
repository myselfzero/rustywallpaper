//! Store page: search NASA Images, Wikimedia Commons and Openverse, show a grid of
//! credited previews, and install a result into the library in one click.
//! The network work happens on the background executor; this file only
//! reads the cached items and draws them.

use gpui_kit::component::input::Input;
use gpui_kit::component::scroll::{Scrollbar, ScrollbarMode};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::palette::Palette;
use crate::store::{Item, MediaFilter, SourceChoice};
use crate::Studio;

impl Studio {
    pub(crate) fn store_chip_style(
        d: gpui::Stateful<gpui::Div>,
        on: bool,
        p: &Palette,
    ) -> gpui::Stateful<gpui::Div> {
        d.h(px(28.))
            .px_2()
            .rounded(px(6.))
            .border_1()
            .border_color(if on { p.accent } else { p.border })
            .bg(if on { p.selection } else { p.tile_bg })
            .flex()
            .items_center()
            .cursor_pointer()
            .text_xs()
            .text_color(if on { p.text } else { p.text_secondary })
            .hover(|s| s.bg(p.tile_hover))
    }

    pub(crate) fn store_begin_search(&mut self, cx: &mut Context<Self>) {
        let q = self.store_query.read(cx).value().trim().to_string();
        let query = if q.is_empty() { "space".to_string() } else { q };
        let source = self.store_source;
        let filter = self.store_kind;
        self.store_gen = self.store_gen.wrapping_add(1);
        let generation = self.store_gen;
        self.store_loading = true;
        self.store_loaded = true;
        self.store_error = None;
        self.store_sel = None;
        self.store_scroll.set_offset(gpui::point(px(0.), px(0.)));
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { crate::store::search(source, filter, &query) })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.store_gen != generation {
                    return;
                }
                this.store_loading = false;
                match result {
                    Ok(items) => {
                        this.store_items = items;
                        this.store_sel = (!this.store_items.is_empty()).then_some(0);
                    }
                    Err(e) => {
                        this.store_items.clear();
                        this.store_error = Some(crate::i18n::tf(
                            "Could not load the store: {error}",
                            &[("error", e)],
                        ));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn store_install(&mut self, index: usize, cx: &mut Context<Self>) {
        if self.store_installing.is_some() {
            return;
        }
        let Some(item) = self.store_items.get(index).cloned() else { return };
        let id = item.id.clone();
        self.store_installing = Some(id.clone());
        self.store_error = None;
        self.store_sel = Some(index);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { crate::store::install(&item) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.store_installing = None;
                match result {
                    Ok(path) => {
                        this.store_installed.insert(id, path.clone());
                        this.refresh(cx);
                        this.toast(crate::i18n::t("Installed"), cx);
                        if let Some(i) = this.videos.iter().position(|v| v == &path) {
                            this.selected = Some(i);
                            this.apply(cx);
                        }
                    }
                    Err(e) => {
                        let name = this
                            .store_items
                            .get(index)
                            .map(|i| i.title.clone())
                            .unwrap_or_default();
                        this.store_error = Some(crate::i18n::tf(
                            "Could not install {name}: {error}",
                            &[("name", name), ("error", e)],
                        ));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn store_search_box(&self, p: Palette) -> AnyElement {
        div()
            .flex_1()
            .min_w(px(200.))
            .max_w(px(420.))
            .h(px(34.))
            .rounded(px(6.))
            .border_1()
            .border_color(p.border)
            .bg(p.tile_bg)
            .px_2()
            .flex()
            .items_center()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(Input::new(&self.store_query).appearance(false).px_0())
            .into_any_element()
    }

    fn store_card(&self, i: usize, item: &Item, p: Palette, cx: &mut Context<Self>) -> AnyElement {
        let installing = self.store_installing.as_deref() == Some(item.id.as_str());
        let installed = self.store_installed.contains_key(&item.id);
        let selected = self.store_sel == Some(i);
        let kind_label = crate::i18n::t(match item.kind {
            crate::store::Kind::Image => "Image",
            crate::store::Kind::Video => "Video",
        });
        let thumb = if item.preview_path.as_os_str().is_empty() {
            v_flex()
                .size_full()
                .items_center()
                .justify_center()
                .bg(p.tile_bg)
                .child(div().text_xs().text_color(p.text_secondary).child(kind_label.to_string()))
                .into_any_element()
        } else {
            img(item.preview_path.clone())
                .w_full()
                .h_full()
                .object_fit(ObjectFit::Cover)
                .into_any_element()
        };
        let source_url = item.source_url.clone();
        let install_enabled = self.store_installing.is_none() && !installed;
        let button_text = if installed {
            crate::i18n::t("Installed").to_string()
        } else if installing {
            crate::i18n::t("Installing…").to_string()
        } else {
            crate::i18n::t("Install").to_string()
        };
        let dims = if item.width > 0 && item.height > 0 {
            format!("{}×{}", item.width, item.height)
        } else {
            String::new()
        };
        let meta = if dims.is_empty() {
            format!("{} · {}", item.author, item.license)
        } else {
            format!("{} · {} · {}", item.author, item.license, dims)
        };
        let idx = i;
        v_flex()
            .id(("store-card", idx as u32))
            .w(px(232.))
            .flex_none()
            .rounded(px(8.))
            .border_1()
            .border_color(if selected { p.accent } else { p.border })
            .bg(p.card_bg)
            .overflow_hidden()
            .cursor_pointer()
            .hover(|s| s.border_color(p.accent))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.store_sel = Some(idx);
                cx.notify();
            }))
            .child(div().relative().w_full().h(px(132.)).bg(p.tile_bg).child(thumb).child(
                div()
                    .absolute()
                    .left(px(6.))
                    .top(px(6.))
                    .px_1p5()
                    .py_0p5()
                    .rounded(px(4.))
                    .bg(Hsla { a: 0.72, ..p.window_bg })
                    .text_xs()
                    .text_color(p.text)
                    .child(kind_label.to_string()),
            ))
            .child(
                v_flex()
                    .w_full()
                    .gap_1()
                    .px_2p5()
                    .py_2()
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .truncate()
                            .text_sm()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(p.text)
                            .child(item.title.clone()),
                    )
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .truncate()
                            .text_xs()
                            .text_color(p.text_secondary)
                            .child(meta),
                    )
                    .when(!item.description.is_empty(), |d| {
                        d.child(
                            div()
                                .w_full()
                                .h(px(34.))
                                .line_clamp(2)
                                .text_xs()
                                .text_color(p.text_tertiary)
                                .child(item.description.clone()),
                        )
                    })
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .gap_1()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_xs()
                                    .text_color(p.text_tertiary)
                                    .child(item.source_name()),
                            )
                            .child(
                                div()
                                    .id(("store-source", idx as u32))
                                    .px_1p5()
                                    .py_0p5()
                                    .rounded(px(4.))
                                    .cursor_pointer()
                                    .text_xs()
                                    .text_color(p.text_secondary)
                                    .hover(|s| s.text_color(p.text))
                                    .on_click(cx.listener(move |_, _, _, _| {
                                        Studio::open_url(&source_url);
                                    }))
                                    .child(crate::i18n::t("Source")),
                            )
                            .child(
                                div()
                                    .id(("store-install", idx as u32))
                                    .px_2()
                                    .py_1()
                                    .rounded(px(5.))
                                    .bg(if install_enabled { p.accent } else { p.tile_bg })
                                    .text_xs()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(if install_enabled { p.accent_text } else { p.text_secondary })
                                    .when(install_enabled, |d| {
                                        d.cursor_pointer().hover(|s| s.opacity(0.9))
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        let can_install = this
                                                            .store_items
                                                            .get(idx)
                                                            .is_some_and(|item| {
                                                                !this.store_installed.contains_key(&item.id)
                                                            });
                                                        if this.store_installing.is_none() && can_install {
                                                            this.store_install(idx, cx);
                                                        }
                                                    }))
                                    .child(button_text),
                            ),
                    ),
            )
            .into_any_element()
    }

    pub(crate) fn render_store(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = self.p;

        let source_chips = [
            (SourceChoice::Nasa, "NASA".to_string()),
            (SourceChoice::Commons, "Wikimedia Commons".to_string()),
            (SourceChoice::Openverse, "Openverse".to_string()),
        ];
        let mut source_row: Vec<AnyElement> = Vec::new();
        for (idx, (choice, label)) in source_chips.into_iter().enumerate() {
            let on = self.store_source == choice;
            // No "All" chip: leaving every source chip dark means all
            // sources, so clicking the active one clears the filter.
            let chip = Self::store_chip_style(
                div().id(("store-source-chip", idx as u32)),
                on,
                &p,
            )
            .child(label)
            .on_click(cx.listener(move |this, _, _, cx| {
                let next = if this.store_source == choice {
                    SourceChoice::All
                } else {
                    choice
                };
                if this.store_source != next {
                    this.store_source = next;
                    this.store_begin_search(cx);
                }
            }))
            .into_any_element();
            source_row.push(chip);
        }

        let mut filter_row: Vec<AnyElement> = Vec::new();
        for (idx, (filter, label)) in [
            (MediaFilter::Image, crate::i18n::t("Image").to_string()),
            (MediaFilter::Video, crate::i18n::t("Video").to_string()),
        ]
        .into_iter()
        .enumerate()
        {
            let on = self.store_kind == filter;
            let chip = Self::store_chip_style(
                div().id(("store-kind-chip", idx as u32)),
                on,
                &p,
            )
            .child(label)
            .on_click(cx.listener(move |this, _, _, cx| {
                let next = if this.store_kind == filter {
                    MediaFilter::All
                } else {
                    filter
                };
                if this.store_kind != next {
                    this.store_kind = next;
                    this.store_begin_search(cx);
                }
            }))
            .into_any_element();
            filter_row.push(chip);
        }

        let topics = [
            (crate::i18n::t("Space"), "space"),
            (crate::i18n::t("Earth"), "earth"),
            (crate::i18n::t("Aurora"), "aurora"),
            (crate::i18n::t("Ocean"), "ocean"),
            (crate::i18n::t("Mountains"), "mountains"),
        ];
        let mut topic_row: Vec<AnyElement> = Vec::new();
        for (idx, (label, query)) in topics.into_iter().enumerate() {
            let chip = Self::store_chip_style(
                div().id(("store-topic", idx as u32)),
                false,
                &p,
            )
            .child(label)
            .on_click(cx.listener(move |this, _, window, cx| {
                this.store_query.update(cx, |state, cx| {
                    state.set_value(query, window, cx);
                });
                this.store_begin_search(cx);
            }))
            .into_any_element();
            topic_row.push(chip);
        }

        let search_action = div()
            .id("store-search-go")
            .h(px(34.))
            .px_3()
            .rounded(px(6.))
            .bg(p.accent)
            .flex()
            .items_center()
            .cursor_pointer()
            .text_sm()
            .font_weight(gpui::FontWeight::SEMIBOLD)
            .text_color(p.accent_text)
            .hover(|s| s.opacity(0.9))
            .on_click(cx.listener(|this, _, _, cx| {
                this.store_begin_search(cx);
            }))
            .child(crate::i18n::t("Search"));

        let mut body: Vec<AnyElement> = Vec::new();
        body.push(
            h_flex()
                .w_full()
                .items_center()
                .gap_2()
                .child(self.store_search_box(p))
                .child(search_action)
                .into_any_element(),
        );
        body.push(
            h_flex()
                .w_full()
                .items_center()
                .gap_2()
                .flex_wrap()
                .child(
                    div()
                        .w(px(48.))
                        .text_xs()
                        .text_color(p.text_tertiary)
                        .child(crate::i18n::t("Source")),
                )
                .children(source_row)
                .child(div().w(px(1.)).h(px(18.)).bg(p.border).mx_1())
                .child(
                    div()
                        .w(px(34.))
                        .text_xs()
                        .text_color(p.text_tertiary)
                        .child(crate::i18n::t("Type")),
                )
                .children(filter_row)
                .into_any_element(),
        );
        body.push(
            h_flex()
                .w_full()
                .items_center()
                .gap_1()
                .flex_wrap()
                .children(topic_row)
                .into_any_element(),
        );
        if let Some(error) = &self.store_error {
            body.push(
                div()
                    .w_full()
                    .rounded(px(8.))
                    .border_1()
                    .border_color(p.danger)
                    .bg(p.tile_bg)
                    .px_3()
                    .py_2()
                    .text_sm()
                    .text_color(p.danger)
                    .child(error.clone())
                    .into_any_element(),
            );
        }
        if self.store_loading {
            body.push(
                div()
                    .w_full()
                    .py_12()
                    .flex()
                    .justify_center()
                    .text_sm()
                    .text_color(p.text_secondary)
                    .child(crate::i18n::t("Searching…"))
                    .into_any_element(),
            );
        } else if self.store_items.is_empty() {
            body.push(
                v_flex()
                    .w_full()
                    .py_12()
                    .items_center()
                    .gap_1()
                    .child(
                        div()
                            .text_sm()
                            .text_color(p.text)
                            .child(crate::i18n::t("Nothing matches")),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(p.text_secondary)
                            .child(crate::i18n::t("Try another search, or clear the filter.")),
                    )
                    .into_any_element(),
            );
        } else {
            let cards: Vec<AnyElement> = self
                .store_items
                .iter()
                .enumerate()
                .map(|(i, item)| self.store_card(i, item, p, cx))
                .collect();
            body.push(
                h_flex()
                    .w_full()
                    .flex_wrap()
                    .items_start()
                    .gap_3()
                    .children(cards)
                    .into_any_element(),
            );
        }

        v_flex()
            .size_full()
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(
                        div()
                            .id("store-body")
                            .flex_1()
                            .min_h_0()
                            .size_full()
                            .overflow_y_scroll()
                            .track_scroll(&self.store_scroll)
                            .px_5()
                            .py_4()
                            .child(
                                v_flex()
                                    .w_full()
                                    .max_w(px(1400.))
                                    .mx_auto()
                                    .gap_3()
                                    .child(
                                        v_flex()
                                            .gap_0()
                                            .child(
                                                div()
                                                    .text_lg()
                                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                                    .text_color(p.text)
                                                    .child(crate::i18n::t("Store")),
                                            )
                                            .child(
                                                div()
                                                    .text_sm()
                                                    .text_color(p.text_secondary)
                                                    .child("NASA · Wikimedia Commons · Openverse"),
                                            ),
                                    )
                                    .children(body),
                            ),
                    )
                    .child(
                        Scrollbar::vertical(&self.store_scroll)
                            .id("store-scrollbar")
                            .mode(ScrollbarMode::Scrolling),
                    ),
            )
            .into_any_element()
    }
}
