use super::*;

impl Panel {
    pub(super) fn file_list(
        &self,
        panel: Div,
        query: Input,
        w: &Window,
        cx: &Context<Self>,
    ) -> Div {
        let p = crate::ui_theme::palette(cx);
        let muted = rgb(crate::ui_theme::color(cx, 0x787e89, 0x666c75));
        let blue = rgb(crate::ui_theme::color(cx, 0x2a4572, 0xd0dffe));
        let border = rgb(crate::ui_theme::color(cx, 0x35578b, 0x7898d0));
        let project = self
            .root
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let expanded = !self.query.read(cx).value().is_empty();
        let height = if expanded {
            (w.viewport_size().height.as_f32() - 58.).clamp(176., 598.)
        } else {
            85.
        };
        let body = height - 118.;
        let panel = panel
            .h(px(height))
            .child(
                h_flex()
                    .h(px(41.))
                    .px(px(8.))
                    .border_b_1()
                    .border_color(rgb(p.popup_border))
                    .child(
                        div()
                            .px(px(8.))
                            .line_height(px(25.))
                            .rounded(px(5.))
                            .border_1()
                            .border_color(border)
                            .bg(rgb(crate::ui_theme::color(cx, 0x243451, 0xe3ecff)))
                            .child(t("Files")),
                    )
                    .child(div().flex_1())
                    .child(div().pr(px(8.)).child(t("Project Files")))
                    .child(self.scope_button(cx)),
            )
            .child(h_flex().px(px(6.)).h(px(44.)).child(query));
        if !expanded {
            return panel;
        }
        let Some(selected) = self.results.files.get(self.selected) else {
            let msg = if self.loading || self.error.is_some() {
                self.status(cx)
            } else if self.results.skipped > 0 {
                format!(
                    "{} · {} {}",
                    t("No matches found"),
                    t("Skipped due to errors or depth limit"),
                    self.results.skipped
                )
            } else {
                t("No matches found").to_owned()
            };
            return panel.child(
                h_flex()
                    .flex_1()
                    .px_4()
                    .justify_center()
                    .text_color(if self.error.is_some() {
                        rgb(p.error)
                    } else {
                        muted
                    })
                    .child(div().whitespace_normal().child(msg)),
            );
        };
        let full = self
            .root
            .join(&selected.path)
            .to_string_lossy()
            .trim_start_matches(r"\\?\")
            .to_owned();
        let rows = uniform_list(
            "quick-file-results",
            self.results.files.len(),
            cx.processor(move |s, range: std::ops::Range<usize>, _, cx| {
                range
                    .map(|i| {
                        let file = &s.results.files[i];
                        let name = file
                            .path
                            .file_name()
                            .unwrap_or_default()
                            .to_string_lossy()
                            .into_owned();
                        let parent = file
                            .path
                            .parent()
                            .unwrap_or(std::path::Path::new(""))
                            .display()
                            .to_string();
                        let active = i == s.selected;
                        let styled = |text: String, ranges: &[std::ops::Range<usize>]| {
                            StyledText::new(text).with_highlights(
                                ranges.iter().filter(|_| active).map(|range| {
                                    (
                                        range.clone(),
                                        HighlightStyle {
                                            background_color: Some(
                                                rgb(crate::ui_theme::color(cx, 0xbb974e, 0xffdf96))
                                                    .into(),
                                            ),
                                            color: Some(rgb(0x080808).into()),
                                            ..Default::default()
                                        },
                                    )
                                }),
                            )
                        };
                        let row = h_flex()
                            .id(("quick-file", i))
                            .h(px(24.))
                            .line_height(px(16.))
                            .px(px(8.))
                            .gap(px(6.))
                            .w_full()
                            .rounded(px(4.))
                            .cursor_pointer()
                            .when(active, |v| v.bg(blue))
                            .when(!active, |v| v.hover(|v| v.bg(rgb(p.hover))))
                            .child(img(file_icon(&file.path, cx)).size(px(16.)).flex_shrink_0())
                            .child(
                                div()
                                    .max_w(relative(0.55))
                                    .truncate()
                                    .child(styled(name, &file.highlights)),
                            )
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .truncate()
                                    .when(!active, |v| v.text_color(muted))
                                    .child(styled(parent, &file.parent_highlights)),
                            )
                            .child(
                                div()
                                    .max_w(relative(0.23))
                                    .truncate()
                                    .when(!active, |v| v.text_color(muted))
                                    .child(project.clone()),
                            )
                            .child(jb_icon("folder_dark.svg").size(px(16.)))
                            .on_click(cx.listener(move |s, _, w, cx| s.open(i, w, cx)));
                        #[cfg(all(test, feature = "desktop-tests"))]
                        let row = row.debug_selector(move || format!("quick-file-{i}").into());
                        row
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .h(px(body))
        .track_scroll(&self.scroll);
        panel.child(div().pt(px(4.)).px(px(7.)).child(rows)).child(
            h_flex()
                .h(px(29.))
                .px(px(11.))
                .gap_2()
                .text_color(muted)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(11.))
                        .truncate()
                        .child(full),
                )
                .when(self.results.truncated, |v| {
                    v.child(format!("{} {}", t("Top files"), scanner::NAME_LIMIT))
                })
                .when(self.results.skipped > 0, |v| {
                    v.child(format!(
                        "{} {}",
                        t("Skipped due to errors or depth limit"),
                        self.results.skipped
                    ))
                })
                .child(
                    div()
                        .id("quick-open")
                        .cursor_pointer()
                        .text_color(rgb(crate::ui_theme::color(cx, 0x77a7ff, 0x315fbd)))
                        .child(t("Open in Editor"))
                        .on_click(cx.listener(|s, _, w, cx| s.open(s.selected, w, cx))),
                ),
        )
    }
}
