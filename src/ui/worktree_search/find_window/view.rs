use super::*;
impl Review {
    fn find_header(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let p = crate::ui_theme::palette(cx);
        h_flex()
            .h(px(32.))
            .flex_shrink_0()
            .px(px(9.))
            .gap(px(5.))
            .border_b_1()
            .border_color(rgb(p.border))
            .child(
                div()
                    .px(px(5.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(t("Find")),
            )
            .children(self.find_window.tabs.iter().enumerate().map(|(i, tab)| {
                let active = i == self.find_window.selected;
                let label = tab.title();
                h_flex()
                    .id(("find-tab", i))
                    .h(px(24.))
                    .px(px(5.))
                    .gap(px(4.))
                    .min_w_0()
                    .rounded(px(4.))
                    .cursor_pointer()
                    .when(active, |h| {
                        h.bg(rgb(p.selection))
                            .border_1()
                            .border_color(rgb(p.drop_border))
                    })
                    .when(!active, |h| h.hover(|h| h.bg(rgb(p.hover))))
                    .when(tab.refresh.is_some(), |v| {
                        v.child(gpui_kit::component::spinner::Spinner::new().small())
                    })
                    .child(div().min_w_0().truncate().child(label.clone()))
                    .tooltip(move |w, cx| Tooltip::new(label.clone()).build(w, cx))
                    .child(
                        Button::new(("find-close", i))
                            .ghost()
                            .xsmall()
                            .icon(jb_icon("closeSmall.svg"))
                            .tooltip(t("Close"))
                            .on_click(cx.listener(move |s, _, w, cx| {
                                cx.stop_propagation();
                                s.close_find_tab(i, w, cx);
                            })),
                    )
                    .on_click(cx.listener(move |s, _, w, cx| {
                        if i < s.find_window.tabs.len() {
                            s.find_window.selected = i;
                            s.find_window.activate(w, cx);
                        }
                    }))
            }))
            .child(div().flex_1())
            .child(
                Button::new("find-hide")
                    .ghost()
                    .small()
                    .icon(jb_icon("hideToolWindow_dark.svg"))
                    .tooltip(t("Hide Find Window"))
                    .on_click(cx.listener(|s, _, w, cx| s.toggle_find_window(w, cx))),
            )
    }
    fn find_tools(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let tool = |id: &'static str, icon: &'static str, label: &'static str| {
            Button::new(id)
                .ghost()
                .w(px(24.))
                .h(px(24.))
                .icon(jb_icon(icon))
                .tooltip(t(label))
                .accessibility_label(t(label))
        };
        v_flex()
            .w(px(32.))
            .h_full()
            .items_center()
            .py(px(3.))
            .gap(px(2.))
            .id("find-tools")
            .overflow_y_scroll()
            .child(
                tool("find-rerun", "refresh_dark.svg", "Rerun")
                    .disabled(self.find_window.current().refresh.is_some())
                    .on_click(cx.listener(|s, _, w, cx| s.rerun_find(w, cx))),
            )
            .child(
                tool("find-previous", "up_dark.svg", "Previous Occurrence")
                    .disabled(self.find_window.current().hits.is_empty())
                    .on_click(cx.listener(|s, _, w, cx| s.next_find(false, w, cx))),
            )
            .child(
                tool("find-next", "down_dark.svg", "Next Occurrence")
                    .disabled(self.find_window.current().hits.is_empty())
                    .on_click(cx.listener(|s, _, w, cx| s.next_find(true, w, cx))),
            )
            .child(
                tool("find-again", "settings_dark.svg", "Find Settings")
                    .on_click(cx.listener(|s, _, w, cx| s.edit_find(w, cx))),
            )
            .child(
                tool("find-expand", "expandAll_dark.svg", "Expand All").on_click(cx.listener(
                    |s, _, w, cx| {
                        s.find_window.active().expand(true);
                        s.find_window.activate(w, cx);
                    },
                )),
            )
            .child(
                tool("find-collapse", "collapseAll_dark.svg", "Collapse All").on_click(
                    cx.listener(|s, _, w, cx| {
                        s.find_window.active().expand(false);
                        s.find_window.activate(w, cx);
                    }),
                ),
            )
            .child(
                tool("find-preview", "layoutEditorPreview_dark.svg", "Preview")
                    .selected(!self.find_window.hide_preview)
                    .on_click(cx.listener(|s, _, w, cx| {
                        s.find_window.hide_preview = !s.find_window.hide_preview;
                        s.find_window.activate(w, cx);
                    })),
            )
    }
    fn find_row(&self, index: usize, cx: &Context<Self>) -> impl IntoElement + use<> {
        let p = crate::ui_theme::palette(cx);
        let tab = self.find_window.current();
        let row = tab.rows[index];
        let depth = match row {
            Row::Targets | Row::Found => 0,
            Row::Query | Row::Unclassified => 1,
            Row::Root => 2,
            Row::Folder(_) => 3,
            Row::Hit(_) => 4,
        };
        let (label, count) = match row {
            Row::Targets => (t("Targets").into(), None),
            Row::Query => (
                if i18n::is_chinese() {
                    format!("{}（{}）", tab.title(), tab.scope)
                } else {
                    format!("{} in {}", tab.title(), tab.scope)
                },
                None,
            ),
            Row::Found => (
                if i18n::is_chinese() {
                    format!("在{}中找到的匹配项", tab.scope)
                } else {
                    format!("Found occurrences in {}", tab.scope)
                },
                Some(tab.hits.len()),
            ),
            Row::Unclassified => (t("Unclassified").into(), Some(tab.hits.len())),
            Row::Root => (
                self.repo
                    .path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned(),
                Some(tab.hits.len()),
            ),
            Row::Folder(i) => (
                tab.groups[i].path.display().to_string(),
                Some(tab.groups[i].hits.len()),
            ),
            Row::Hit(_) => (String::new(), None),
        };
        let selected = tab.selected == row;
        h_flex()
            .id(("find-row", index))
            .w_full()
            .h(px(HIT_HEIGHT))
            .line_height(px(20.))
            .rounded(px(4.))
            .pl(px(2. + depth as f32 * 18.))
            .pr(px(4.))
            .gap(px(4.))
            .cursor_pointer()
            .when(selected, |v| v.bg(rgb(p.selection)))
            .when(!selected, |v| v.hover(|s| s.bg(rgb(p.hover))))
            .when(row.branch(), |v| {
                v.child(
                    div()
                        .id(("find-chevron", index))
                        .size(px(14.))
                        .child(
                            jb_icon(if tab.collapsed.contains(&row) {
                                "chevronRight_dark.svg"
                            } else {
                                "chevronDown_dark.svg"
                            })
                            .size(px(14.)),
                        )
                        .on_click(cx.listener(move |s, e: &ClickEvent, w, cx| {
                            cx.stop_propagation();
                            if e.click_count() == 1 {
                                s.activate_find_row(row, true, w, cx);
                            }
                        })),
                )
            })
            .when(matches!(row, Row::Root | Row::Folder(_)), |v| {
                v.child(img(themed_asset("jb/folder_dark_4x.svg", cx)).size(px(16.)))
            })
            .when(row == Row::Query, |v| {
                v.child(jb_icon("search_dark.svg").size(px(14.)))
            })
            .when(!label.is_empty(), |v| {
                v.child(
                    div()
                        .min_w_0()
                        .truncate()
                        .when(depth == 0, |v| v.font_weight(FontWeight::SEMIBOLD))
                        .child(label),
                )
            })
            .when_some(count, |v, n| {
                v.child(div().text_color(rgb(p.muted)).child(tab.count(n)))
            })
            .map(|v| {
                if let Row::Hit(i) = row {
                    let h = &tab.hits[i];
                    let path = h.path.display().to_string();
                    v.child(
                        div()
                            .text_color(rgb(p.muted))
                            .child((h.line + 1).to_string()),
                    )
                    .child(div().min_w_0().truncate().child(highlighted(h, true, cx)))
                    .child(div().flex_1())
                    .child(
                        div()
                            .max_w(relative(0.40))
                            .truncate()
                            .text_color(rgb(p.muted))
                            .child(
                                h.path
                                    .file_name()
                                    .unwrap_or_default()
                                    .to_string_lossy()
                                    .into_owned(),
                            ),
                    )
                    .tooltip(move |w, cx| Tooltip::new(path.clone()).build(w, cx))
                } else {
                    v
                }
            })
            .on_click(cx.listener(move |s, e: &ClickEvent, w, cx| {
                s.activate_find_row(row, e.click_count() == 2, w, cx)
            }))
    }

    pub(in crate::ui) fn find_results(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let p = crate::ui_theme::palette(cx);
        let tab = self.find_window.current();
        let height = self
            .git_tool_split
            .read(cx)
            .sizes()
            .get(1)
            .map_or(170., |h| h.as_f32() - 40.);
        let preview = !self.find_window.hide_preview;
        let list = uniform_list(
            "find-results",
            tab.rows.len(),
            cx.processor(|s, range: std::ops::Range<usize>, _, cx| {
                range
                    .filter(|i| {
                        s.find_window.available() && *i < s.find_window.current().rows.len()
                    })
                    .map(|i| s.find_row(i, cx))
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(&tab.scroll)
        .size_full();
        v_flex()
            .size_full()
            .rounded(px(10.))
            .overflow_hidden()
            .bg(rgb(p.background))
            .text_color(rgb(p.foreground))
            .text_size(px(12.))
            .track_focus(self.find_window.focus.as_ref().unwrap())
            .key_context("FindResults")
            .on_action(cx.listener(Self::find_key))
            .on_action(cx.listener(|s, _: &CloseFile, w, cx| {
                cx.stop_propagation();
                s.close_find_tab(s.find_window.selected, w, cx);
            }))
            .on_action(cx.listener(|s, _: &Back, w, cx| {
                cx.stop_propagation();
                s.toggle_find_window(w, cx);
            }))
            .child(self.find_header(cx))
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .items_stretch()
                    .child(self.find_tools(cx))
                    .child(div().flex_1().min_w_0().h_full().pr(px(6.)).child(list))
                    .when(preview, |v| {
                        v.child(
                            div()
                                .w(relative(0.49))
                                .h_full()
                                .border_l_1()
                                .border_color(rgb(p.border))
                                .overflow_hidden()
                                .map(|v| {
                                    if let Row::Hit(i) = tab.selected {
                                        v.child(Panel::preview(&tab.hits[i], height, false, cx))
                                    } else {
                                        v.child(
                                            h_flex()
                                                .size_full()
                                                .justify_center()
                                                .text_color(rgb(p.muted))
                                                .child(t("Select item to preview")),
                                        )
                                    }
                                }),
                        )
                    }),
            )
    }
}
