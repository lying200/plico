//! Keymap page. The tree and the recorder edit only this settings session.
//! Rebased ce76b45 KeymapPanel and ShortcutFilteringPanel.
use super::*;
use crate::keymap::{self, Active, Catalog, Label, Overrides, display, text};
use gpui_kit::component::menu::PopupMenu;
use std::rc::Rc;
mod recorder;
#[cfg(all(test, feature = "desktop-tests"))]
mod tests;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Row {
    Group(Label),
    Action(usize),
}
#[derive(Clone, Copy)]
enum Edit {
    Record(Option<usize>),
    Remove(usize),
    Clear,
    Reset,
}

pub(super) struct Panel {
    catalog: Rc<Catalog>,
    changes: Overrides,
    filter: Entity<InputState>,
    by_key: Option<String>,
    recorder: Option<WeakEntity<recorder::Recorder>>,
    expanded: HashSet<Label>,
    focus: FocusHandle,
    scroll: UniformListScrollHandle,
    selection: Option<Row>,
    changed_only: bool,
    edit_menu_open: bool,
    replace_invalid_file: bool,
}

impl Panel {
    pub(super) fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let filter = cx.new(|cx| {
            InputState::new(window, cx).placeholder(text(("Search actions", "搜索操作")))
        });
        cx.subscribe(&filter, |s, input, event, cx| {
            if let InputEvent::Change = event {
                if s.by_key.is_some() && input.read(cx).value().is_empty() {
                    return;
                }
                s.by_key = None;
                s.filter_changed(cx);
            }
        })
        .detach();
        let active = cx.global::<Active>();
        Self {
            catalog: active.catalog.clone(),
            changes: active.changes.clone(),
            filter,
            by_key: None,
            recorder: None,
            expanded: HashSet::new(),
            focus: cx.focus_handle().tab_stop(true),
            scroll: UniformListScrollHandle::new(),
            selection: None,
            changed_only: false,
            edit_menu_open: false,
            replace_invalid_file: false,
        }
    }
    pub(super) fn recording(&self) -> bool {
        self.recorder
            .as_ref()
            .is_some_and(|weak| weak.upgrade().is_some())
    }
    pub(super) fn modified(&self, cx: &App) -> bool {
        self.replace_invalid_file || self.changes != cx.global::<Active>().changes
    }
    pub(super) fn apply(&mut self, cx: &mut Context<Self>) -> Result<(), String> {
        keymap::apply(self.changes.clone(), cx)?;
        self.replace_invalid_file = false;
        cx.notify();
        Ok(())
    }
    fn restore_defaults(&mut self, cx: &mut Context<Self>) {
        self.changes.clear();
        self.replace_invalid_file = cx.global::<Active>().warning.is_some();
        self.changed_only = false;
        self.filter_changed(cx);
    }

    fn filter_changed(&mut self, cx: &mut Context<Self>) {
        self.edit_menu_open = false;
        self.selection = None;
        self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        cx.notify();
    }
    fn filtered(&self, cx: &App) -> bool {
        self.by_key.is_some()
            || !self.filter.read(cx).value().trim().is_empty()
            || self.changed_only
    }
    fn rows(&self, cx: &App) -> Vec<Row> {
        let query = self.filter.read(cx).value().trim().to_lowercase();
        let mut groups: Vec<(Label, Vec<usize>)> = Vec::new();
        let mut positions = std::collections::HashMap::new();
        for (i, entry) in self.catalog.entries.iter().enumerate() {
            if self.changed_only && !self.changes.contains_key(&entry.id) {
                continue;
            }
            let group = entry.group();
            let keys = entry.keys(&self.changes);
            if let Some(key) = &self.by_key {
                if !keys.iter().any(|s| keymap::collides(key, s, cx)) {
                    continue;
                }
            } else if !query.is_empty() {
                let words = [entry.name.0, entry.name.1, group.0, group.1, &entry.id]
                    .join(" ")
                    .to_lowercase();
                if !query.split_whitespace().all(|word| {
                    words.contains(word)
                        || keys
                            .iter()
                            .any(|s| display(s).to_lowercase().contains(word))
                }) {
                    continue;
                }
            }
            let pos = positions.entry(group).or_insert_with(|| {
                groups.push((group, Vec::new()));
                groups.len() - 1
            });
            groups[*pos].1.push(i);
        }
        // Match KeymapPanel's leading categories. The remaining groups are
        // Plico's focus scopes, independent of toolkit initialization order.
        groups.sort_by_key(|(label, _)| {
            let priority = match label.0 {
                "Editor Actions" => 0,
                "Main Menu" => 1,
                "Git" => 2,
                "Git Log" => 3,
                "Project" => 4,
                "Diff" => 5,
                _ => 6,
            };
            (priority, text(*label))
        });
        let filtered = self.filtered(cx);
        let mut rows = Vec::new();
        for (label, mut items) in groups {
            rows.push(Row::Group(label));
            if filtered || self.expanded.contains(&label) {
                items.sort_by_key(|&index| text(self.catalog.entries[index].name));
                rows.extend(items.into_iter().map(Row::Action));
            }
        }
        rows
    }

    fn activate(&mut self, row: Row, w: &mut Window, cx: &mut Context<Self>) {
        match row {
            Row::Group(group) => {
                if !self.filtered(cx) && !self.expanded.remove(&group) {
                    self.expanded.insert(group);
                }
                cx.notify();
            }
            Row::Action(index) => self.edit(index, Edit::Record(None), w, cx),
        }
    }

    fn edit(&mut self, index: usize, edit: Edit, w: &mut Window, cx: &mut Context<Self>) {
        self.selection = Some(Row::Action(index));
        let entry = &self.catalog.entries[index];
        match edit {
            Edit::Record(replace) => {
                recorder::open(self, Some((index, replace)), w, cx);
            }
            Edit::Remove(position) => {
                let mut keys = entry.keys(&self.changes).to_vec();
                if position < keys.len() {
                    keys.remove(position);
                    entry.set(keys, &mut self.changes);
                }
            }
            Edit::Clear => entry.set(Vec::new(), &mut self.changes),
            Edit::Reset => {
                self.changes.remove(&entry.id);
            }
        }
        cx.notify();
    }

    fn edit_menu(&self, mut menu: PopupMenu, i: usize, cx: &Context<Self>) -> PopupMenu {
        let entry = &self.catalog.entries[i];
        let item = |caption: String, action: Edit| {
            let owner = cx.entity().downgrade();
            PopupMenuItem::new(caption).on_click(move |_, w, cx| {
                let _ = owner.update(cx, |s, cx| s.edit(i, action, w, cx));
            })
        };
        let keys = entry.keys(&self.changes);
        menu = menu.item(item(
            text(("Add Keyboard Shortcut…", "添加键盘快捷键…")).to_owned(),
            Edit::Record(None),
        ));
        for (n, key) in keys.iter().enumerate() {
            menu = menu
                .separator()
                .item(item(
                    format!("{} {}", text(("Replace", "替换")), display(key)),
                    Edit::Record(Some(n)),
                ))
                .item(item(
                    format!("{} {}", text(("Remove", "移除")), display(key)),
                    Edit::Remove(n),
                ));
        }
        if keys.len() > 1 {
            menu = menu.item(item(
                text(("Remove All Shortcuts", "清除全部快捷键")).to_owned(),
                Edit::Clear,
            ));
        }
        menu.separator().item(
            item(
                text(("Reset Shortcuts", "恢复此操作的默认快捷键")).to_owned(),
                Edit::Reset,
            )
            .disabled(!self.changes.contains_key(&entry.id)),
        )
    }

    fn tree_row(&self, row: Row, pos: usize, cx: &Context<Self>) -> AnyElement {
        let p = crate::ui_theme::palette(cx);
        let selected = self.selection == Some(row);
        let owner = cx.entity().downgrade();
        let line = h_flex()
            .id(("keymap-row", pos))
            .h(px(26.))
            .w_full()
            .min_w_0()
            .px_2()
            .gap_1()
            .rounded(px(4.))
            .when(selected, |v| v.bg(rgb(p.selection)))
            .when(!selected, |v| v.hover(|v| v.bg(rgb(p.hover))))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |s, _, w, cx| {
                    s.focus.focus(w, cx);
                    s.selection = Some(row);
                    cx.notify();
                }),
            )
            .on_click(cx.listener(move |s, e: &ClickEvent, w, cx| {
                if matches!(row, Row::Group(_)) || e.click_count() == 2 {
                    s.activate(row, w, cx);
                }
            }));
        match row {
            Row::Group(group) => {
                let open = self.filtered(cx) || self.expanded.contains(&group);
                line.child(
                    jb_icon(if open {
                        "chevronDown_dark.svg"
                    } else {
                        "chevronRight_dark.svg"
                    })
                    .size(px(14.)),
                )
                .child(jb_icon("folder_dark.svg").size(px(16.)))
                .child(div().truncate().child(text(group)))
                .into_any_element()
            }
            Row::Action(index) => {
                let entry = &self.catalog.entries[index];
                let modified = self.changes.contains_key(&entry.id);
                let keys = entry.keys(&self.changes);
                line.pl(px(40.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .when(modified, |v| v.font_weight(FontWeight::SEMIBOLD))
                            .child(text(entry.name)),
                    )
                    .children(keys.iter().map(|key| {
                        div()
                            .px_1()
                            .rounded(px(3.))
                            .text_size(px(12.))
                            .bg(rgb(p.panel))
                            .border_1()
                            .border_color(rgb(p.border))
                            .child(display(key))
                    }))
                    .when(keys.is_empty(), |v| {
                        v.child(div().text_color(rgb(p.muted)).child("—"))
                    })
                    .context_menu(move |menu, _, cx| {
                        if let Some(owner) = owner.upgrade() {
                            owner.update(cx, |s, cx| s.edit_menu(menu, index, cx))
                        } else {
                            menu
                        }
                    })
                    .into_any_element()
            }
        }
    }

    fn move_tree(&mut self, e: &keymap::LocalKey, _: &mut Window, cx: &mut Context<Self>) {
        let rows = self.rows(cx);
        if rows.is_empty() {
            return;
        }
        let pos = self
            .selection
            .and_then(|s| rows.iter().position(|r| *r == s));
        let current = pos.unwrap_or(0);
        let next = match e.keystroke.key.as_str() {
            "up" => current.saturating_sub(1),
            "down" => pos.map_or(0, |i| (i + 1).min(rows.len() - 1)),
            "home" => 0,
            "end" => rows.len() - 1,
            "menu" if matches!(rows[current], Row::Action(_)) => {
                self.edit_menu_open = true;
                current
            }
            "left" | "right" if !self.filtered(cx) => {
                let right = e.keystroke.key == "right";
                if let Row::Group(group) = rows[current] {
                    if right {
                        self.expanded.insert(group);
                    } else {
                        self.expanded.remove(&group);
                    }
                    current
                } else if !right {
                    rows[..current]
                        .iter()
                        .rposition(|r| matches!(r, Row::Group(_)))
                        .unwrap_or(current)
                } else {
                    current
                }
            }
            _ => return,
        };
        self.selection = Some(rows[next]);
        self.scroll.scroll_to_item(next, ScrollStrategy::Nearest);
        cx.stop_propagation();
        cx.notify();
    }
}

impl Render for Panel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = crate::ui_theme::palette(cx);
        let rows = self.rows(cx);
        let selected = self.selection.and_then(|r| match r {
            Row::Action(i) if rows.contains(&r) => Some(i),
            _ => None,
        });
        let filtered = self.filtered(cx);
        let owner = cx.entity().downgrade();
        let menu_owner = owner.clone();
        let rows_owner = owner.clone();
        let tool = |id, icon, name: Label| {
            Button::new(id)
                .ghost()
                .small()
                .size(px(26.))
                .icon(jb_icon(icon).size(px(16.)))
                .tooltip(text(name))
                .accessibility_label(text(name))
        };
        let scheme = if self.changes.is_empty() {
            "Windows"
        } else {
            text(("Windows copy", "Windows 副本"))
        };
        v_flex()
            .size_full()
            .min_h_0()
            .min_w_0()
            .gap_1()
            .child(
                h_flex()
                    .gap_2()
                    .flex_shrink_0()
                    .child(
                        div()
                            .h(px(28.))
                            .flex()
                            .items_center()
                            .px_2()
                            .min_w(px(140.))
                            .bg(rgb(p.background))
                            .border_1()
                            .border_color(rgb(p.border))
                            .rounded(px(4.))
                            .child(scheme),
                    )
                    .child(
                        tool(
                            "keymap-scheme",
                            "settings_dark.svg",
                            ("Keymap Options", "快捷键方案选项"),
                        )
                        .dropdown_menu(move |menu, _, cx| {
                            let modified = owner
                                .upgrade()
                                .is_some_and(|p| !p.read(cx).changes.is_empty())
                                || cx.global::<Active>().warning.is_some();
                            let owner = owner.clone();
                            menu.item(
                                PopupMenuItem::new(t("Restore Defaults"))
                                    .disabled(!modified)
                                    .on_click(move |_, _, cx| {
                                        let _ = owner.update(cx, |s, cx| s.restore_defaults(cx));
                                    }),
                            )
                        }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(rgb(p.muted))
                            .child(text(("All projects and windows", "适用于所有项目和窗口"))),
                    ),
            )
            .when_some(cx.global::<Active>().warning.clone(), |v, warn| {
                v.child(div().text_color(rgb(p.error)).child(warn))
            })
            .child(div().h(px(1.)).bg(rgb(p.border)).mt_1().mb_1())
            .child(
                h_flex()
                    .flex_shrink_0()
                    .min_w_0()
                    .flex_wrap()
                    .gap_1()
                    .child(
                        tool(
                            "keymap-expand",
                            "expandAll_dark.svg",
                            ("Expand All", "全部展开"),
                        )
                        .disabled(filtered)
                        .on_click(cx.listener(|s, _, _, cx| {
                            s.expanded = s.catalog.entries.iter().map(|e| e.group()).collect();
                            cx.notify();
                        })),
                    )
                    .child(
                        tool(
                            "keymap-collapse",
                            "collapseAll_dark.svg",
                            ("Collapse All", "全部折叠"),
                        )
                        .disabled(filtered)
                        .on_click(cx.listener(|s, _, _, cx| {
                            s.expanded.clear();
                            s.filter_changed(cx);
                        })),
                    )
                    .child(
                        tool(
                            "keymap-edit",
                            "edit_dark.svg",
                            ("Edit Shortcut", "编辑快捷键"),
                        )
                        .disabled(selected.is_none())
                        .dropdown_menu(move |menu, _, cx| {
                            if let (Some(i), Some(owner)) = (selected, menu_owner.upgrade()) {
                                owner.update(cx, |s, cx| s.edit_menu(menu, i, cx))
                            } else {
                                menu
                            }
                        })
                        .open(self.edit_menu_open && selected.is_some())
                        .clear_on_close(true)
                        .on_open_change(cx.listener(
                            |s, open: &bool, _, cx| {
                                s.edit_menu_open = *open;
                                cx.notify();
                            },
                        )),
                    )
                    .child(
                        Button::new("keymap-modified")
                            .ghost()
                            .small()
                            .selected(self.changed_only)
                            .label(text(("Modified", "已修改")))
                            .on_click(cx.listener(|s, _, _, cx| {
                                s.changed_only = !s.changed_only;
                                s.filter_changed(cx);
                            })),
                    )
                    .child(
                        div().flex_1().min_w(px(96.)).child(
                            Input::new(&self.filter)
                                .small()
                                .prefix(jb_icon("search_dark.svg"))
                                .cleanable(true),
                        ),
                    )
                    .child(
                        Button::new("keymap-find-key")
                            .ghost()
                            .small()
                            .label(
                                self.by_key.as_ref().map(|k| display(k)).unwrap_or_else(|| {
                                    text(("Find Shortcut", "按键查找")).to_owned()
                                }),
                            )
                            .on_click(cx.listener(|s, _, w, cx| recorder::open(s, None, w, cx))),
                    )
                    .when(self.by_key.is_some(), |v| {
                        v.child(
                            tool(
                                "keymap-clear-key",
                                "closeSmall.svg",
                                ("Clear Filtering", "清除筛选"),
                            )
                            .on_click(cx.listener(|s, _, _, cx| {
                                s.by_key = None;
                                s.filter_changed(cx);
                            })),
                        )
                    }),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .p_1()
                    .border_1()
                    .border_color(rgb(p.border))
                    .track_focus(&self.focus)
                    .key_context("KeymapTree")
                    .on_action(cx.listener(Self::move_tree))
                    .on_action(
                        cx.listener(|s, _: &gpui_kit::component::dialog::Confirm, w, cx| {
                            let rows = s.rows(cx);
                            if let Some(row) = s
                                .selection
                                .filter(|r| rows.contains(r))
                                .or_else(|| rows.first().copied())
                            {
                                s.activate(row, w, cx);
                            }
                        }),
                    )
                    .when(rows.is_empty(), |v| {
                        v.child(
                            div()
                                .p_3()
                                .text_color(rgb(p.muted))
                                .child(text(("No matching actions", "没有匹配的操作"))),
                        )
                    })
                    .when(!rows.is_empty(), |v| {
                        v.child(
                            uniform_list("keymap-tree", rows.len(), move |range, _, cx| {
                                rows_owner
                                    .update(cx, |s, cx| {
                                        range
                                            .map(|pos| s.tree_row(rows[pos], pos, cx))
                                            .collect::<Vec<_>>()
                                    })
                                    .unwrap_or_default()
                            })
                            .size_full()
                            .track_scroll(&self.scroll),
                        )
                    }),
            )
    }
}
