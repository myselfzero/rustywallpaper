//! Workshop page: browse the Steam Workshop for Wallpaper Engine inside the
//! studio. Subscribing happens in Steam; subscribed items show up in the
//! library through the WE library scan and can be applied from their card.

use gpui_kit::component::input::Input;
use gpui_kit::component::scroll::{Scrollbar, ScrollbarMode};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::palette::Palette;
use crate::workshop::{Item, KIND_FILTERS, Sort};
use crate::Studio;

impl Studio {
    pub(crate) fn workshop_begin_search(&mut self, cx: &mut Context<Self>) {
        let query = self.workshop_query.read(cx).value().trim().to_string();
        let sort = self.workshop_sort;
        let kind = self.workshop_kind;
        let page = self.workshop_page.max(1);
        self.workshop_page = page;
        self.workshop_gen = self.workshop_gen.wrapping_add(1);
        let generation = self.workshop_gen;
        self.workshop_loading = true;
        self.workshop_loaded = true;
        self.workshop_error = None;
        self.workshop_sel = None;
        self.workshop_scroll.set_offset(gpui::point(px(0.), px(0.)));
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { crate::workshop::search(sort, &query, kind, page) })
                .await;
            let preview_jobs = match &result {
                Ok(listing) => crate::workshop::preview_jobs(&listing.items),
                Err(_) => Vec::new(),
            };
            let mut accepted = false;
            let _ = this.update(cx, |this, cx| {
                if this.workshop_gen != generation {
                    return;
                }
                accepted = true;
                this.workshop_loading = false;
                match result {
                    Ok(listing) => {
                        this.workshop_items = listing.items;
                        this.workshop_page = listing.page.max(1);
                        this.workshop_pages = listing.total_pages;
                        this.workshop_total = listing.total_count;
                        this.workshop_sel = (!this.workshop_items.is_empty()).then_some(0);
                        this.workshop_have = this
                            .videos
                            .iter()
                            .filter_map(|p| crate::workshop_meta::workshop_id_for_path(p))
                            .collect();
                    }
                    Err(e) => {
                        this.workshop_items.clear();
                        this.workshop_error = Some(crate::i18n::tf(
                            "Could not load the Workshop: {error}",
                            &[("error", e)],
                        ));
                    }
                }
                cx.notify();
            });
            if !accepted || preview_jobs.is_empty() {
                return;
            }
            // Thumbnails arrive after the grid is already on screen.
            let found = cx
                .background_executor()
                .spawn(async move { crate::workshop::fetch_previews(preview_jobs) })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.workshop_gen != generation {
                    return;
                }
                for (id, path) in found {
                    if let Some(item) = this.workshop_items.iter_mut().find(|i| i.id == id) {
                        item.preview_path = path;
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn workshop_search_box(&self, p: Palette) -> AnyElement {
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
            .child(Input::new(&self.workshop_query).appearance(false).px_0())
            .into_any_element()
    }

    fn workshop_card(&self, i: usize, item: &Item, p: Palette, cx: &mut Context<Self>) -> AnyElement {
        let selected = self.workshop_sel == Some(i);
        let have = self.workshop_have.contains(&item.id);
        let library_index = have.then(|| {
            self.videos
                .iter()
                .position(|v| {
                    crate::workshop_meta::workshop_id_for_path(v).as_deref() == Some(item.id.as_str())
                })
        }).flatten();
        let badge = if item.kind.is_empty() {
            crate::i18n::t("Workshop").to_string()
        } else {
            crate::i18n::t(item.kind.as_str()).to_string()
        };
        let thumb = if item.preview_path.as_os_str().is_empty() {
            v_flex()
                .size_full()
                .items_center()
                .justify_center()
                .bg(p.tile_bg)
                .child(div().text_xs().text_color(p.text_secondary).child(badge.clone()))
                .into_any_element()
        } else {
            img(item.preview_path.clone())
                .w_full()
                .h_full()
                .object_fit(ObjectFit::Cover)
                .into_any_element()
        };
        let meta = format!(
            "{} · {}",
            crate::workshop::format_count(item.subscriptions),
            crate::workshop::format_size(item.size_bytes)
        );
        let tags = item.tags.join(" · ");
        let id = item.id.clone();
        let page_url = crate::workshop::page_url(&item.id);
        let idx = i;
        v_flex()
            .id(("workshop-card", idx as u32))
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
                this.workshop_sel = Some(idx);
                cx.notify();
            }))
            .child(
                div()
                    .relative()
                    .w_full()
                    .h(px(132.))
                    .bg(p.tile_bg)
                    .child(thumb)
                    .child(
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
                            .child(badge),
                    )
                    .when(have, |d| {
                        d.child(
                            div()
                                .absolute()
                                .right(px(6.))
                                .top(px(6.))
                                .px_1p5()
                                .py_0p5()
                                .rounded(px(4.))
                                .bg(p.accent)
                                .text_xs()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(p.accent_text)
                                .child(crate::i18n::t("In library")),
                        )
                    }),
            )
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
                    .when(!tags.is_empty(), |d| {
                        d.child(
                            div()
                                .w_full()
                                .min_w_0()
                                .truncate()
                                .text_xs()
                                .text_color(p.text_tertiary)
                                .child(tags),
                        )
                    })
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .gap_1()
                            .when(library_index.is_some(), |d| {
                                let apply_id = item.id.clone();
                                d.child(
                                    div()
                                        .id(("workshop-apply", idx as u32))
                                        .px_2()
                                        .py_1()
                                        .rounded(px(5.))
                                        .border_1()
                                        .border_color(p.accent)
                                        .text_xs()
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(p.accent)
                                        .cursor_pointer()
                                        .hover(|s| s.bg(p.tile_hover))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            let id = apply_id.clone();
                                            if let Some(i) = this.videos.iter().position(|v| {
                                                crate::workshop_meta::workshop_id_for_path(v).as_deref()
                                                    == Some(id.as_str())
                                            }) {
                                                this.selected = Some(i);
                                                this.apply(cx);
                                            }
                                        }))
                                        .child(crate::i18n::t("Apply")),
                                )
                            })
                            .child(
                                div()
                                    .id(("workshop-steam", idx as u32))
                                    .px_2()
                                    .py_1()
                                    .rounded(px(5.))
                                    .bg(p.accent)
                                    .text_xs()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(p.accent_text)
                                    .cursor_pointer()
                                    .hover(|s| s.opacity(0.9))
                                    .on_click(cx.listener(move |_, _, _, _| {
                                        Studio::open_url(&crate::workshop::steam_url(&id));
                                    }))
                                    .child(crate::i18n::t("Open in Steam")),
                            )
                            .child(
                                div()
                                    .id(("workshop-page", idx as u32))
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .px_1p5()
                                    .py_1()
                                    .text_xs()
                                    .text_color(p.text_secondary)
                                    .cursor_pointer()
                                    .hover(|s| s.text_color(p.text))
                                    .on_click(cx.listener(move |_, _, _, _| {
                                        Studio::open_url(&page_url);
                                    }))
                                    .child(crate::i18n::t("Steam page")),
                            ),
                    ),
            )
            .into_any_element()
    }

    pub(crate) fn render_workshop(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = self.p;

        let sorts = [
            (Sort::Trend, crate::i18n::t("Popular").to_string()),
            (Sort::Recent, crate::i18n::t("Recent").to_string()),
            (Sort::TopRated, crate::i18n::t("Top rated").to_string()),
            (Sort::Subscribed, crate::i18n::t("Most subscribed").to_string()),
        ];
        let mut sort_row: Vec<AnyElement> = Vec::new();
        for (idx, (sort, label)) in sorts.into_iter().enumerate() {
            let on = self.workshop_sort == sort;
            let chip = Self::store_chip_style(div().id(("workshop-sort", idx as u32)), on, &p)
                .child(label)
                .on_click(cx.listener(move |this, _, _, cx| {
                    if this.workshop_sort != sort {
                        this.workshop_sort = sort;
                        this.workshop_page = 1;
                        this.workshop_begin_search(cx);
                    }
                }))
                .into_any_element();
            sort_row.push(chip);
        }

        let mut kind_row: Vec<AnyElement> = Vec::new();
        for (idx, _) in KIND_FILTERS.iter().enumerate() {
            let kind_const = KIND_FILTERS[idx];
            let on = self.workshop_kind == Some(kind_const);
            let chip = Self::store_chip_style(div().id(("workshop-kind", idx as u32)), on, &p)
                .child(crate::i18n::t(kind_const))
                .on_click(cx.listener(move |this, _, _, cx| {
                    // Clicking the active kind clears it (no "All" chip).
                    let next = if this.workshop_kind == Some(kind_const) {
                        None
                    } else {
                        Some(kind_const)
                    };
                    if this.workshop_kind != next {
                        this.workshop_kind = next;
                        this.workshop_page = 1;
                        this.workshop_begin_search(cx);
                    }
                }))
                .into_any_element();
            kind_row.push(chip);
        }

        let search_action = div()
            .id("workshop-search-go")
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
                this.workshop_page = 1;
                this.workshop_begin_search(cx);
            }))
            .child(crate::i18n::t("Search"));

        let mut body: Vec<AnyElement> = Vec::new();
        body.push(
            h_flex()
                .w_full()
                .items_center()
                .gap_2()
                .child(self.workshop_search_box(p))
                .child(search_action)
                .into_any_element(),
        );
        body.push(
            h_flex()
                .w_full()
                .items_center()
                .gap_2()
                .flex_wrap()
                .children(sort_row)
                .child(div().w(px(1.)).h(px(18.)).bg(p.border).mx_1())
                .child(
                    div()
                        .w(px(34.))
                        .text_xs()
                        .text_color(p.text_tertiary)
                        .child(crate::i18n::t("Type")),
                )
                .children(kind_row)
                .into_any_element(),
        );
        if let Some(error) = &self.workshop_error {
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
        if self.workshop_loading {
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
        } else if self.workshop_items.is_empty() && self.workshop_error.is_none() {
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
        } else if !self.workshop_items.is_empty() {
            let cards: Vec<AnyElement> = self
                .workshop_items
                .iter()
                .enumerate()
                .map(|(i, item)| self.workshop_card(i, item, p, cx))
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
            let pages = self.workshop_pages.max(1);
            let page = self.workshop_page.max(1);
            let pager_text = crate::i18n::tf(
                "Page {page} of {pages}",
                &[("page", page.to_string()), ("pages", pages.to_string())],
            );
            let prev_page = page.saturating_sub(1).max(1);
            let next_page = (page + 1).min(pages);
            let can_prev = page > 1;
            let can_next = page < pages;
            body.push(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_center()
                    .gap_3()
                    .child(
                        div()
                            .id("workshop-prev")
                            .px_3()
                            .py_1()
                            .rounded(px(5.))
                            .bg(if can_prev { p.tile_bg } else { p.card_bg })
                            .border_1()
                            .border_color(p.border)
                            .text_xs()
                            .text_color(if can_prev { p.text } else { p.text_tertiary })
                            .when(can_prev, |d| {
                                d.cursor_pointer().hover(|s| s.bg(p.tile_hover))
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if can_prev && this.workshop_page != prev_page {
                                    this.workshop_page = prev_page;
                                    this.workshop_begin_search(cx);
                                }
                            }))
                            .child("‹"),
                    )
                    .child(div().text_xs().text_color(p.text_secondary).child(pager_text))
                    .child(
                        div()
                            .id("workshop-next")
                            .px_3()
                            .py_1()
                            .rounded(px(5.))
                            .bg(if can_next { p.tile_bg } else { p.card_bg })
                            .border_1()
                            .border_color(p.border)
                            .text_xs()
                            .text_color(if can_next { p.text } else { p.text_tertiary })
                            .when(can_next, |d| {
                                d.cursor_pointer().hover(|s| s.bg(p.tile_hover))
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if can_next && this.workshop_page != next_page {
                                    this.workshop_page = next_page;
                                    this.workshop_begin_search(cx);
                                }
                            }))
                            .child("›"),
                    )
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
                            .id("workshop-body")
                            .flex_1()
                            .min_h_0()
                            .size_full()
                            .overflow_y_scroll()
                            .track_scroll(&self.workshop_scroll)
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
                                                    .child(crate::i18n::t("Workshop")),
                                            )
                                            .child(
                                                div()
                                                    .text_sm()
                                                    .text_color(p.text_secondary)
                                                    .child("Steam · Wallpaper Engine"),
                                            ),
                                    )
                                    .children(body),
                            ),
                    )
                    .child(
                        Scrollbar::vertical(&self.workshop_scroll)
                            .id("workshop-scrollbar")
                            .mode(ScrollbarMode::Scrolling),
                    ),
            )
            .into_any_element()
    }
}
