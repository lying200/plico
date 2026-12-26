use super::*;
use gpui_kit::component::Icon;

const LOCAL: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16"><circle cx="8" cy="8" r="6.5" fill="none" stroke="black"/><circle cx="8" cy="8" r="2.5" fill="none" stroke="black"/></svg>"#;
use super::super::controls::FILTER;

fn outline(cx: &App) -> Rgba {
    rgb(crate::ui_theme::color(cx, 0x42454e, 0xb4b8bf))
}

impl Editor {
    fn list_key(&mut self, e: &crate::keymap::LocalKey, w: &mut Window, cx: &mut Context<Self>) {
        let mods = e.keystroke.modifiers;
        match e.keystroke.key.as_str() {
            "insert" => self.new_scope(w, cx),
            "delete" => self.remove(w, cx),
            "d" if mods.control => self.duplicate(w, cx),
            "up" => self.step(true, mods.alt, w, cx),
            "down" => self.step(false, mods.alt, w, cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    fn sidebar(&self, w: &Window, cx: &Context<Self>) -> impl IntoElement + use<> {
        let p = crate::ui_theme::palette(cx);
        let owner = cx.entity().downgrade();
        let focused = self.list_focus.is_focused(w);
        let count = self.draft.items.len();
        let tool = |id: &'static str, icon: &'static str, title: &'static str| {
            Button::new(id)
                .ghost()
                .small()
                .size(px(23.))
                .icon(jb_icon(icon))
                .tooltip(t(title))
                .accessibility_label(t(title))
        };
        v_flex()
            .h_full()
            .w(px(160.))
            .flex_shrink_0()
            .border_r_1()
            .border_color(rgb(p.border))
            .track_focus(&self.list_focus)
            .key_context("ScopeList")
            .on_action(cx.listener(Self::list_key))
            .child(
                h_flex()
                    .h(px(26.))
                    .flex_shrink_0()
                    .gap(px(3.))
                    .px(px(2.))
                    .border_b_1()
                    .border_color(rgb(p.border))
                    .child(
                        tool("scope-add", "add_dark.svg", "Add Scope")
                            .disabled(count >= 64)
                            .dropdown_menu(move |menu, _, _| {
                                let owner = owner.clone();
                                menu.label(t("Add Scope")).item(
                                    PopupMenuItem::new(t("Local"))
                                        .icon(Icon::default().data(LOCAL))
                                        .on_click(move |_, w, cx| {
                                            let _ = owner.update(cx, |s, cx| s.new_scope(w, cx));
                                        }),
                                )
                            }),
                    )
                    .child(
                        tool("scope-remove", "remove_dark.svg", "Remove Scope")
                            .disabled(self.current.is_none())
                            .on_click(cx.listener(|s, _, w, cx| s.remove(w, cx))),
                    )
                    .child(
                        tool("scope-duplicate", "copy_dark.svg", "Duplicate Scope")
                            .disabled(self.current.is_none() || count >= 64)
                            .on_click(cx.listener(|s, _, w, cx| s.duplicate(w, cx))),
                    )
                    .child(div().flex_1())
                    .child(
                        tool("scope-up", "up_dark.svg", "Move Up")
                            .disabled(!self.current.is_some_and(|i| i > 0))
                            .on_click(cx.listener(|s, _, w, cx| s.step(true, true, w, cx))),
                    )
                    .child(
                        tool("scope-down", "down_dark.svg", "Move Down")
                            .disabled(!self.current.is_some_and(|i| i + 1 < count))
                            .on_click(cx.listener(|s, _, w, cx| s.step(false, true, w, cx))),
                    ),
            )
            .when(count == 0, |v| {
                v.child(
                    div()
                        .text_center()
                        .mt(px((w.viewport_size().height.as_f32() * 0.29).min(185.)))
                        .text_color(rgb(p.muted))
                        .child(t("No scopes added")),
                )
            })
            .when(count > 0, |v| {
                v.child(
                    div().flex_1().min_h_0().px(px(8.)).pt(px(2.)).child(
                        uniform_list(
                            "scope-items",
                            count,
                            cx.processor(move |s, range: std::ops::Range<usize>, _, cx| {
                                range
                                    .map(|index| {
                                        let selected = s.current == Some(index);
                                        h_flex()
                                            .id(("scope-item", index))
                                            .w_full()
                                            .h(px(22.))
                                            .px(px(3.))
                                            .gap(px(4.))
                                            .rounded(px(4.))
                                            .when(selected, |v| {
                                                v.bg(rgb(if focused {
                                                    p.selection
                                                } else {
                                                    p.inactive_selection
                                                }))
                                            })
                                            .when(!selected, |v| v.hover(|v| v.bg(rgb(p.hover))))
                                            .child(Icon::default().data(LOCAL).size(px(15.)))
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .truncate()
                                                    .child(s.draft.items[index].name.clone()),
                                            )
                                            .on_click(cx.listener(move |s, _, w, cx| {
                                                s.list_focus.focus(w, cx);
                                                s.select(index, w, cx);
                                            }))
                                    })
                                    .collect::<Vec<_>>()
                            }),
                        )
                        .track_scroll(&self.list_scroll)
                        .size_full(),
                    ),
                )
            })
    }

    fn controls(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let legend = |name: &'static str, color: u32| {
            h_flex()
                .gap(px(4.))
                .child(div().size(px(10.)).bg(rgb(color)))
                .child(t(name))
        };
        let button = |id: &'static str, name: &'static str, include, recursive| {
            Button::new(id)
                .w_full()
                .h(px(28.))
                .min_h(px(28.))
                .rounded(px(4.))
                .border_color(outline(cx))
                .disabled(!self.tree.enabled(recursive))
                .label(t(name))
                .on_click(cx.listener(move |s, _, w, cx| s.edit_pattern(include, recursive, w, cx)))
        };
        v_flex()
            .w(px(140.))
            .h_full()
            .pt(px(3.))
            .gap(px(7.))
            .flex_shrink_0()
            .child(button("scope-include", "Include", true, false))
            .child(button(
                "scope-include-dir",
                "Include Recursively",
                true,
                true,
            ))
            .child(button("scope-exclude", "Exclude", false, false))
            .child(button(
                "scope-exclude-dir",
                "Exclude Recursively",
                false,
                true,
            ))
            .child(div().flex_1())
            .child(
                v_flex()
                    .gap(px(4.))
                    .when(self.tree.included, |v| v.opacity(0.45))
                    .child(legend(
                        "Recursively included",
                        crate::ui_theme::color(cx, 0xa5c25c, 0x0a7700),
                    ))
                    .child(legend(
                        "Partially included",
                        crate::ui_theme::color(cx, 0x589df6, 0x0032a0),
                    )),
            )
    }

    fn details(&self, w: &Window, cx: &Context<Self>) -> impl IntoElement + use<> {
        let p = crate::ui_theme::palette(cx);
        let input = |field: &Entity<InputState>| {
            let focus = field.read(cx).focus_handle(cx).is_focused(w);
            Input::new(field)
                .h(px(28.))
                .min_h(px(28.))
                .focus_bordered(false)
                .rounded(px(3.))
                .border_color(outline(cx))
                .when(focus, |i| {
                    i.border_2()
                        .border_color(rgb(crate::ui_theme::color(cx, 0x3574f0, 0x315fbd)))
                })
        };
        let error = self
            .error
            .as_ref()
            .or(self.tree.message.as_ref())
            .or_else(|| self.tree.count.as_ref()?.as_ref().err());
        let status = if let Some(error) = error {
            i18n::scope_error(error)
        } else if self.tree.count.is_none() {
            if i18n::is_chinese() {
                "计数中…"
            } else {
                "Counting…"
            }
            .into()
        } else if self.tree.loading() {
            t("Loading…").into()
        } else if let Some(Ok((matches, count, partial))) = self.tree.count.as_ref() {
            if i18n::is_chinese() {
                let suffix = if *partial { "（部分计数）" } else { "" };
                format!("范围包含 {matches} 个文件，共 {count} 个{suffix}")
            } else {
                let suffix = if *partial { " (partial count)" } else { "" };
                format!("Scope contains {matches} of total {count} files{suffix}")
            }
        } else {
            String::new()
        };
        v_flex().flex_1().min_w_0().h_full().px(px(10.)).pt(px(11.)).pb(px(10.))
            .child(h_flex().gap(px(12.)).h(px(28.)).flex_shrink_0().child(t("Name:"))
                .child(div().min_w_0().flex_1().child(input(&self.name))))
            .child(h_flex().gap(px(12.)).h(px(28.)).flex_shrink_0().mt(px(13.)).child(t("Pattern:"))
                .child(div().min_w_0().flex_1().font_family(crate::ui_font::editor_family(cx)).child(input(&self.input))))
            .child(div().mt(px(6.)).pl(px(55.)).line_height(px(17.)).text_color(rgb(p.muted))
                .whitespace_normal().child(t("Use file:*.txt to match all 'txt' files in the project, file:path_in_project//* to match all files in a directory recursively.")))
            .child(h_flex().h(px(38.)).flex_shrink_0().gap(px(3.)).pl(px(5.))
                .child(Button::new("scope-show-files").small().ghost().size(px(22.)).child(img(themed_asset("jb/file-anyType_dark_4x.svg",cx)).size(px(16.))).selected(self.tree.files).tooltip(t("Show Files"))
                    .on_click(cx.listener(|s,_,_,cx| {s.tree.files=!s.tree.files;s.tree.clear_selection();s.preview(cx);cx.notify();})))
                .child(Button::new("scope-filter").small().ghost().size(px(22.)).icon(Icon::default().data(FILTER)).selected(self.tree.included).tooltip(t("Show Included Only"))
                    .on_click(cx.listener(|s,_,_,cx| {s.tree.included=!s.tree.included;s.tree.clear_selection();s.preview(cx);cx.notify();})))
                .child(div().flex_1().min_w_0().text_right().truncate().when(error.is_some(),|v|v.text_color(rgb(p.error))).child(status)))
            .child(h_flex().flex_1().min_h_0().gap(px(13.)).child(self.directory_tree(w,cx)).child(self.controls(cx)))
    }
}

impl Render for Editor {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = crate::ui_theme::palette(cx);
        let action = |id: &'static str, name: &'static str| {
            Button::new(id)
                .w(px(72.))
                .h(px(24.))
                .rounded(px(4.))
                .border_color(outline(cx))
                .label(t(name))
        };
        let height = (w.viewport_size().height.as_f32() - 46.).clamp(320., 680.);
        v_flex()
            .w_full()
            .h(px(height))
            .flex_shrink_0()
            .bg(rgb(p.panel))
            .text_size(px(12.5))
            .text_color(rgb(p.foreground))
            .child(
                h_flex()
                    .h(px(32.))
                    .flex_shrink_0()
                    .pl(px(12.))
                    .gap(px(12.))
                    .border_b_1()
                    .border_color(rgb(p.popup_border))
                    .child(img(crate::assets::APP_ICON).size(px(16.)))
                    .child(t("Scopes")),
            )
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .child(self.sidebar(w, cx))
                    .when(self.current.is_some(), |v| v.child(self.details(w, cx)))
                    .when(self.current.is_none(), |v| {
                        v.child(
                            div()
                                .flex_1()
                                .text_center()
                                .child(t("Select a scope to view or edit its details here")),
                        )
                    }),
            )
            .child(
                h_flex()
                    .h(px(46.))
                    .px(px(14.))
                    .flex_shrink_0()
                    .gap(px(12.))
                    .border_t_1()
                    .border_color(rgb(p.border))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(rgb(p.error))
                            .when(self.current.is_none(), |v| {
                                v.children(self.error.as_deref().map(i18n::scope_error))
                            }),
                    )
                    .child(
                        action("scope-ok", "OK")
                            .primary()
                            .on_click(cx.listener(|s, _, w, cx| s.finish(true, w, cx))),
                    )
                    .child(
                        action("scope-cancel", "Cancel")
                            .on_click(cx.listener(|s, _, w, cx| s.finish(false, w, cx))),
                    )
                    .child(
                        action("scope-apply", "Apply")
                            .disabled(self.draft == self.saved)
                            .on_click(cx.listener(|s, _, _, cx| {
                                s.save(false, cx);
                            })),
                    ),
            )
            .capture_action(cx.listener(|s, _: &Enter, w, cx| {
                cx.stop_propagation();
                s.finish(true, w, cx);
            }))
    }
}
