//! The Commit tree owns keyboard focus and selection, independently of the commit message.
use super::*;
use gpui_kit::component::{ActiveTheme, tooltip::Tooltip};
use plico::git::Area;
use std::{collections::HashSet, path::Path};

fn tree_path(path: &Path) -> String {
    path.to_string_lossy()
        .replace('/', std::path::MAIN_SEPARATOR_STR)
}

fn tool(id: &'static str, asset: &'static str) -> Button {
    Button::new(id)
        .ghost()
        .small()
        .w(px(22.))
        .h(px(22.))
        .icon_size(px(16.))
        .icon(icon(asset))
}

impl LocalView {
    pub(crate) fn focus_tree(&self, window: &mut Window, cx: &mut App) {
        self.focus.focus(window, cx);
    }

    fn select_row(&mut self, row: usize, cx: &mut Context<Self>) {
        let Some(item) = self.model.rows().get(row) else {
            return;
        };
        self.rollback_scope = Some((item.area(), self.model.inclusion_paths(row)));
        self.model.select_row(row);
        self.scroll.scroll_to_item(row, ScrollStrategy::Nearest);
        cx.emit(PreviewSelected);
        cx.notify();
    }

    fn step(&mut self, forward: bool, cx: &mut Context<Self>) {
        let Some(row) = self.model.focused_row() else {
            return;
        };
        let next = if forward {
            (row + 1).min(self.model.rows().len() - 1)
        } else {
            row.saturating_sub(1)
        };
        if next != row {
            self.select_row(next, cx);
        }
    }

    fn move_in_tree(&mut self, right: bool, cx: &mut Context<Self>) {
        let Some(row) = self.model.focused_row() else {
            return;
        };
        let rows = self.model.rows();
        let depth = rows[row].depth();
        if rows[row].expanded() == Some(!right) {
            self.model.toggle(row);
            self.select_row(row, cx);
        } else if right {
            if rows.get(row + 1).is_some_and(|r| r.depth() > depth) {
                self.select_row(row + 1, cx);
            }
        } else if let Some(parent) = (0..row).rev().find(|i| rows[*i].depth() < depth) {
            self.select_row(parent, cx);
        }
    }

    fn activate_row(&mut self, cx: &mut Context<Self>) {
        let Some(row) = self.model.focused_row() else {
            return;
        };
        if self.model.rows()[row].expanded().is_some() {
            self.model.toggle(row);
            self.select_row(row, cx);
        } else {
            self.show_diff(cx);
        }
    }

    fn inclusion_ids(&self, row: usize) -> HashSet<InclusionIdentity> {
        let files = self.model.files();
        let item = &self.model.rows()[row];
        let identity =
            |f: &plico::git::Change| CommitFile::from_change(f).map(|f| InclusionIdentity::of(&f));
        match item {
            Row::Entry {
                row: file_tree::Row::File { index, .. },
                ..
            } => identity(&files[*index]).into_iter().collect(),
            Row::Entry {
                area,
                row: file_tree::Row::Folder { path, .. },
            } => files
                .iter()
                .filter(|f| f.area == *area && f.path.starts_with(path))
                .filter_map(identity)
                .collect(),
            Row::Group { area, .. } => files
                .iter()
                .filter(|f| f.area == *area)
                .filter_map(identity)
                .collect(),
        }
    }

    fn inclusion_enabled(&self, cx: &App) -> bool {
        !self.refresh.read(cx).busy() && self.error.is_none() && !self.writing()
    }

    fn toggle_inclusion(&mut self, row: usize, cx: &mut Context<Self>) {
        if !self.inclusion_enabled(cx)
            || self
                .model
                .rows()
                .get(row)
                .is_none_or(|r| r.area() == Area::Ignored)
        {
            return;
        }
        let ids = self.inclusion_ids(row);
        let (included, total) = self.scope.read(cx).counts(&ids);
        if total > 0 {
            self.scope
                .update(cx, |scope, cx| scope.set_scope(&ids, included < total, cx));
        }
    }

    pub(super) fn changes_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let can_expand = self
            .model
            .rows()
            .iter()
            .any(|row| row.expanded() == Some(false));
        let can_collapse = self
            .model
            .rows()
            .iter()
            .any(|row| row.expanded() == Some(true));
        h_flex()
            .h(px(28.))
            .flex_shrink_0()
            .px(px(7.))
            .gap(px(4.))
            .child(
                tool("local-refresh", "jb/refresh_dark.svg")
                    .tooltip(crate::keymap::hint(
                        t("Refresh"),
                        "LocalChanges",
                        &Refresh,
                        cx,
                    ))
                    .loading(self.refresh.read(cx).feedback())
                    .disabled(self.write_token.is_some())
                    .on_click(cx.listener(|s, _, _, cx| s.refresh(cx))),
            )
            .child(
                tool("local-rollback", "jb/rollback_dark.svg")
                    .tooltip(crate::keymap::hint(
                        t("Rollback…"),
                        "LocalChanges",
                        &Rollback,
                        cx,
                    ))
                    .disabled(!self.can_rollback(cx))
                    .on_click(cx.listener(|s, _, _, cx| s.request_rollback(cx))),
            )
            .child(
                tool("local-diff", "jb/diff_dark.svg")
                    .tooltip(crate::keymap::hint(
                        t("Show Diff"),
                        "LocalChanges",
                        &ShowDiff,
                        cx,
                    ))
                    .disabled(self.preview_change(cx).is_none())
                    .on_click(cx.listener(|s, _, _, cx| s.show_diff(cx))),
            )
            .child(self.view_options(cx))
            .child(
                div()
                    .w(px(1.))
                    .h(px(20.))
                    .bg(rgb(crate::ui_theme::palette(cx).border)),
            )
            .child(
                tool("local-locate", "jb/locate_dark.svg")
                    .tooltip(t("Show selected change"))
                    .disabled(self.model.selected().is_none())
                    .on_click(cx.listener(|s, _, w, cx| {
                        if let Some(change) = s.model.selected().map(|i| s.model.files()[i].clone())
                        {
                            if let Some(row) = s.model.reveal(&change) {
                                s.focus_tree(w, cx);
                                s.select_row(row, cx);
                            }
                        }
                    })),
            )
            .child(
                tool("local-expand", "jb/expandAll_dark.svg")
                    .tooltip(t("Expand All"))
                    .disabled(!can_expand)
                    .on_click(cx.listener(|s, _, w, cx| {
                        s.focus_tree(w, cx);
                        s.model.expand_all();
                        cx.notify();
                    })),
            )
            .child(
                tool("local-collapse", "jb/collapseAll_dark.svg")
                    .tooltip(t("Collapse All"))
                    .disabled(!can_collapse)
                    .on_click(cx.listener(|s, _, w, cx| {
                        s.focus_tree(w, cx);
                        s.model.collapse_groups();
                        cx.notify();
                    })),
            )
            .when(
                self.refresh.read(cx).feedback() && self.model.files().is_empty(),
                |v| {
                    v.child(
                        div()
                            .truncate()
                            .text_color(rgb(crate::ui_theme::palette(cx).muted))
                            .child(t("Loading local changes…")),
                    )
                },
            )
    }

    pub(super) fn changes_tree(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let selection = crate::ui_style::row_selection(&self.focus, window, cx);
        let focused = self.model.focused_row();
        let tree = uniform_list(
            "local-tree",
            self.model.rows().len(),
            cx.processor(move |s, range: std::ops::Range<usize>, _, cx| {
                range
                    .map(|row| s.tree_row(row, (focused == Some(row)).then_some(selection), cx))
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.scroll)
        .size_full();
        #[cfg(all(test, feature = "desktop-tests"))]
        let tree = tree.debug_selector(|| "local-tree".into());
        div()
            .relative()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .overflow_hidden()
            .key_context("LocalChanges")
            .track_focus(&self.focus)
            .on_action(cx.listener(|s, _: &ShowDiff, _, cx| s.show_diff(cx)))
            .on_action(cx.listener(|s, _: &ActivateRow, _, cx| s.activate_row(cx)))
            .on_action(cx.listener(|s, _: &NextFile, _, cx| s.step(true, cx)))
            .on_action(cx.listener(|s, _: &PreviousFile, _, cx| s.step(false, cx)))
            .on_action(cx.listener(|s, _: &TreeLeft, _, cx| s.move_in_tree(false, cx)))
            .on_action(cx.listener(|s, _: &TreeRight, _, cx| s.move_in_tree(true, cx)))
            .on_action(cx.listener(|s, _: &ToggleInclusion, _, cx| {
                if let Some(row) = s.model.focused_row() {
                    s.toggle_inclusion(row, cx);
                }
            }))
            .on_action(cx.listener(|s, _: &Refresh, _, cx| s.refresh(cx)))
            .on_action(cx.listener(|s, _: &Rollback, _, cx| s.request_rollback(cx)))
            .on_action(cx.listener(|s, _: &ToggleDirectory, _, cx| s.toggle_directory(cx)))
            .child(tree)
            .when(
                self.refresh.read(cx).loaded()
                    && self.error.is_none()
                    && self.model.files().is_empty(),
                |v| {
                    v.child(
                        div()
                            .absolute()
                            .top_0()
                            .left_0()
                            .p_3()
                            .child(t("No changes to commit.")),
                    )
                },
            )
    }

    fn tree_row(
        &self,
        row: usize,
        selection: Option<u32>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let item = &self.model.rows()[row];
        let area = item.area();
        let palette = crate::ui_theme::palette(cx);
        let (label, detail, path, image, color) = match item {
            Row::Group { count, .. } => (
                t(if area == Area::Untracked {
                    "Unversioned Files"
                } else {
                    area.label()
                })
                .to_owned(),
                Some(crate::ui_style::file_count(*count)),
                None,
                None,
                palette.foreground,
            ),
            Row::Entry {
                row:
                    file_tree::Row::Folder {
                        label, path, count, ..
                    },
                ..
            } => (
                tree_path(label),
                Some(crate::ui_style::file_count(*count)),
                Some(tree_path(path)),
                Some(crate::ui_style::themed_asset("jb/folder_dark_4x.svg", cx)),
                palette.foreground,
            ),
            Row::Entry {
                row: file_tree::Row::File { index, .. },
                ..
            } => {
                let file = &self.model.files()[*index];
                let parent = file
                    .path
                    .parent()
                    .filter(|p| !self.model.grouped() && *p != Path::new(""));
                (
                    file.path
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned(),
                    parent.map(tree_path),
                    Some(tree_path(&file.path)),
                    Some(crate::ui_style::file_icon(&file.path, cx)),
                    if area == Area::Ignored {
                        palette.muted
                    } else {
                        crate::ui_style::change_color(file, cx)
                    },
                )
            }
        };
        let branch = item.expanded();
        let group = matches!(item, Row::Group { .. });
        let (included, total) = self.scope.read(cx).counts(&self.inclusion_ids(row));
        let rollback_enabled = area == Area::WorkingTree && self.can_rollback(cx);
        let context_owner = cx.entity().downgrade();
        let height = px((f32::from(cx.theme().font_size) + 10.).max(22.));
        h_flex()
            .id(("local-row", row))
            .relative()
            .w_full()
            .h(height)
            .pl(px(
                crate::ui_style::TREE_INSET + item.depth() as f32 * crate::ui_style::TREE_INDENT
            ))
            .pr(px(crate::ui_style::TREE_INSET))
            .gap(px(4.))
            .when_some(selection, |v, color| {
                v.child(crate::ui_style::tree_selection(color))
            })
            .child(
                div()
                    .id(("local-arrow", row))
                    .w(px(16.))
                    .flex_shrink_0()
                    .h_full()
                    .flex()
                    .items_center()
                    .when_some(branch, |v, expanded| {
                        v.cursor_pointer()
                            .child(icon(if expanded {
                                "jb/chevronDown_dark.svg"
                            } else {
                                "jb/chevronRight_dark.svg"
                            }))
                            .on_click(cx.listener(move |s, _, w, cx| {
                                cx.stop_propagation();
                                s.focus_tree(w, cx);
                                s.model.toggle(row);
                                cx.notify();
                            }))
                    }),
            )
            .when(area != Area::Ignored, |v| {
                v.child(
                    crate::ui_style::checkbox(("commit-file", row), cx)
                        .flex_shrink_0()
                        .checked(total > 0 && included == total)
                        .indeterminate(included > 0 && included < total)
                        .accessibility_label(label.clone())
                        .tooltip(t("Commit entire file, including unstaged changes"))
                        .disabled(!self.inclusion_enabled(cx) || total == 0)
                        .on_click(cx.listener(move |s, _: &bool, w, cx| {
                            cx.stop_propagation();
                            s.focus_tree(w, cx);
                            s.select_row(row, cx);
                            s.toggle_inclusion(row, cx);
                        })),
                )
            })
            .when_some(image, |v, image| {
                v.child(img(image).size(px(16.)).flex_shrink_0())
            })
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .gap(px(5.))
                    .id(("local-label", row))
                    .when_some(path, |v, text| {
                        v.tooltip(move |w, cx| Tooltip::new(text.clone()).build(w, cx))
                    })
                    .child(
                        div()
                            .max_w_full()
                            .min_w_0()
                            .flex_shrink_0()
                            .truncate()
                            .text_color(rgb(color))
                            .when(group && area != Area::Untracked, |v| {
                                v.font_weight(FontWeight::SEMIBOLD)
                            })
                            .child(label),
                    )
                    .when_some(detail, |v, text| {
                        v.child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .truncate()
                                .text_color(rgb(palette.muted))
                                .child(text),
                        )
                    }),
            )
            .when(group && self.refresh.read(cx).feedback(), |v| {
                v.child(
                    div()
                        .truncate()
                        .text_color(rgb(palette.muted))
                        .child(t("updating…")),
                )
            })
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |s, _, w, cx| {
                    s.focus_tree(w, cx);
                    s.select_row(row, cx);
                }),
            )
            .on_click(cx.listener(move |s, e: &ClickEvent, w, cx| {
                s.focus_tree(w, cx);
                s.select_row(row, cx);
                if e.click_count() == 2 {
                    s.activate_row(cx);
                }
            }))
            .context_menu(move |menu, _, _| {
                let owner = context_owner.clone();
                menu.item(
                    PopupMenuItem::new(t("Rollback…"))
                        .disabled(!rollback_enabled)
                        .on_click(move |_, _, cx| {
                            let _ = owner.update(cx, |s, cx| s.request_rollback(cx));
                        }),
                )
            })
    }
}
