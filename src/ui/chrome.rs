//! Main-window chrome coordination.
//! Private implementation; shared lifecycle state remains owned by Review.
use super::*;
use crate::keymap::GitCommand;

#[derive(Clone, Copy)]
enum TabIcon {
    File(&'static str),
    Action(&'static str),
}

impl TabIcon {
    fn menu_item(self, caption: String) -> PopupMenuItem {
        PopupMenuItem::element(move |_, _| {
            // Keep the file type's own colours, just as in the strip. Using a
            // monochrome action mask would turn a TypeScript badge into a square.
            let icon = match self {
                Self::File(path) => img(path).size(px(16.)).flex_shrink_0().into_any_element(),
                Self::Action(name) => jb_icon(name).flex_shrink_0().into_any_element(),
            };
            h_flex()
                .min_w_0()
                .gap(px(6.))
                .child(icon)
                .child(div().min_w_0().truncate().child(caption.clone()))
        })
    }
}

#[derive(Clone, Copy, PartialEq)]
struct TabLayout {
    active: Option<EntityId>,
    tab: Bounds<Pixels>,
    viewport: Bounds<Pixels>,
    more: bool,
}

#[derive(Clone, Default)]
pub(super) struct TabStrip {
    scroll: ScrollHandle,
    layout: std::rc::Rc<std::cell::Cell<Option<TabLayout>>>,
}

const MORE_WIDTH: f32 = 24.;
const TAB_GAP: f32 = 4.;

impl TabStrip {
    fn viewport(&self, active: Option<EntityId>, selected: usize) -> Stateful<Div> {
        let strip = self.clone();
        if self.layout.get().is_none_or(|old| old.active != active) {
            self.scroll.scroll_to_item(selected);
        }
        h_flex()
            .on_children_prepainted(move |_, window, _| {
                let scroll = &strip.scroll;
                let Some(tab) = scroll.bounds_for_item(selected) else {
                    return;
                };
                let viewport = scroll.bounds();
                let old = strip.layout.get();
                // Count the space recovered by removing More, so it disappears as soon as
                // the complete row fits without it.
                let had_more = old.is_some_and(|layout| layout.more);
                let reserved = if had_more { MORE_WIDTH + TAB_GAP } else { 0. };
                let more = scroll.max_offset().x > px(reserved);
                let layout = TabLayout {
                    active,
                    tab,
                    viewport,
                    more,
                };
                if old == Some(layout) {
                    return;
                }
                strip.layout.set(Some(layout));
                // GPUI reveals an item against the previous viewport. A resize or a change
                // in trailing actions may have changed the available width in this frame.
                let x = scroll.offset().x;
                let clipped =
                    tab.left() + x < viewport.left() || tab.right() + x > viewport.right();
                if clipped || had_more != more {
                    scroll.scroll_to_item(selected);
                    window.request_animation_frame();
                }
            })
            .id("editor-tab-strip")
            .flex_1()
            .min_w_0()
            .h_full()
            .gap(px(TAB_GAP))
            .overflow_x_scroll()
            .track_scroll(&self.scroll)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum MainMenuSection {
    Navigate,
    Git,
}

fn titlebar_tool(id: &'static str, asset: &'static str, cx: &App) -> Button {
    // Keep the 16 px artwork at its native size, inside a full toolbar target.
    let tint = crate::ui_theme::color(cx, 0xced0d6, 0x6c707e);
    let hover = crate::ui_theme::color(cx, 0x393b40, 0xdfe1e5);
    titlebar_button(id)
        .custom(ButtonCustomVariant::new(cx))
        .group(id)
        .p_0()
        .w(px(34.))
        .h(px(32.))
        .flex_shrink_0()
        .child(
            h_flex()
                .size(px(26.))
                .justify_center()
                .rounded(px(5.))
                .group_hover(id, move |style| style.bg(rgb(hover)))
                .child(jb_icon(asset).text_color(rgb(tint))),
        )
}

impl Review {
    // Keyboard commands and menu clicks share the same guarded entry points.
    pub(super) fn invoke_git_command(
        &mut self,
        action: GitCommand,
        unshallow: Option<Repository>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.welcome
            || self.operation.busy()
            || self.settings_open
            || w.has_active_dialog(cx)
            || w.has_active_sheet(cx)
        {
            return;
        }
        match action {
            GitCommand::Push => self.open_push(w, cx),
            GitCommand::Update => self.open_project_update(w, cx),
            GitCommand::Pull => self.open_pull(w, cx),
            GitCommand::Fetch => self.start_fetch(w, cx),
            GitCommand::Remotes => self.open_remotes(w, cx),
            GitCommand::Clone => self.open_clone(w, cx),
            GitCommand::Reflog => self.open_reflog(w, cx),
            GitCommand::Tag => self.open_tag(w, cx),
            GitCommand::Init => self.open_init(w, cx),
            GitCommand::Worktrees => self.open_worktrees(w, cx),
            GitCommand::Unshallow => {
                if let Some(repo) = unshallow {
                    self.start_unshallow(repo, w, cx);
                }
            }
        }
    }

    pub(super) fn show_main_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.main_menu_popup.is_some()
            || self.welcome
            || self.settings_open
            || window.has_active_dialog(cx)
            || window.has_active_sheet(cx)
        {
            return;
        }
        self.main_menu_unshallow = self.unshallow_repository(window, cx);
        self.main_menu_origin = window.focused(cx);
        self.main_menu_popup = Some(MainMenuSection::Navigate);
        cx.notify();
    }

    pub(super) fn main_menu(&self, cx: &mut Context<Self>) -> AnyElement {
        if self.main_menu_popup.is_none() {
            return titlebar_menu(
                titlebar_menu_button("main-menu")
                    .focus_handle(self.main_menu_focus.clone())
                    .ghost()
                    .icon(jb_icon("windowsMenu@20x20_dark.svg"))
                    .icon_size(px(20.))
                    .tooltip(crate::keymap::hint(
                        t("Main menu"),
                        "Review",
                        &ShowMainMenu,
                        cx,
                    ))
                    .accessibility_label(t("Main menu"))
                    .on_click(cx.listener(|s, _, window, cx| s.show_main_menu(window, cx))),
            )
            .into_any_element();
        }

        let owner = cx.entity().downgrade();
        let navigate_owner = owner.clone();
        let navigate_lifecycle = owner.clone();
        let git_lifecycle = owner.clone();
        let origin = self
            .main_menu_origin
            .clone()
            .unwrap_or_else(|| self.focus.clone());
        let navigate_origin = origin.clone();
        let disabled = self.operation.busy() || self.settings_open;
        let navigation = titlebar_menu_button("navigate-menu")
            .focus_handle(self.main_menu_focus.clone())
            .ghost()
            .label(t("Navigate"))
            .on_hover(cx.listener(|s, hovered, w, cx| {
                if *hovered {
                    s.switch_main_menu(MainMenuSection::Navigate, w, cx);
                }
            }))
            .dropdown_menu(move |menu, _, cx| {
                let can_back = navigate_owner
                    .upgrade()
                    .is_some_and(|v| v.read(cx).can_review_navigate(false));
                let can_forward = navigate_owner
                    .upgrade()
                    .is_some_and(|v| v.read(cx).can_review_navigate(true));
                let back = navigate_owner.clone();
                let forward = navigate_owner.clone();
                let files = navigate_owner.clone();
                let text = navigate_owner.clone();
                menu.action_context(navigate_origin.clone())
                    .min_w(px(313.))
                    .icon_size(px(16.))
                    .shortcut_size(px(13.))
                    .disabled_opacity(0.45)
                    .item(
                        PopupMenuItem::new(t("Back"))
                            .icon(jb_icon("left_dark.svg"))
                            .disabled(!can_back)
                            .action(Box::new(ReviewBack))
                            .on_click(move |_, w, cx| {
                                let _ = back.update(cx, |s, cx| s.review_navigate(false, w, cx));
                            }),
                    )
                    .item(
                        PopupMenuItem::new(t("Forward"))
                            .icon(jb_icon("right_dark.svg"))
                            .disabled(!can_forward)
                            .action(Box::new(ReviewForward))
                            .on_click(move |_, w, cx| {
                                let _ = forward.update(cx, |s, cx| s.review_navigate(true, w, cx));
                            }),
                    )
                    .separator()
                    .item(
                        PopupMenuItem::element(|_, cx| {
                            h_flex()
                                .w_full()
                                .justify_between()
                                .child(t("Search Everywhere"))
                                .child(
                                    div()
                                        .text_size(px(13.))
                                        .text_color(cx.theme().muted_foreground)
                                        .child(crate::keymap::shortcut(
                                            "Review",
                                            &SearchEverywhere,
                                            cx,
                                        )),
                                )
                        })
                        .icon(jb_icon("search_dark.svg"))
                        .disabled(disabled)
                        .on_click(move |_, w, cx| {
                            let _ = files.update(cx, |s, cx| s.open_search(true, w, cx));
                        }),
                    )
                    .separator()
                    .item(
                        PopupMenuItem::new(t("Find in Files"))
                            .disabled(disabled)
                            .action(Box::new(FindInFiles))
                            .on_click(move |_, w, cx| {
                                let _ = text.update(cx, |s, cx| s.find_in_files(w, cx));
                            }),
                    )
                    .select_first()
            })
            .open(self.main_menu_popup == Some(MainMenuSection::Navigate))
            .clear_on_close(true)
            .on_open_change(move |open, _, cx| {
                let _ = navigate_lifecycle.update(cx, |s, cx| {
                    s.main_menu_changed(MainMenuSection::Navigate, *open, cx)
                });
            });
        let git = titlebar_menu_button("git-main-menu")
            .ghost()
            .label("Git")
            .on_hover(cx.listener(|s, hovered, w, cx| {
                if *hovered {
                    s.switch_main_menu(MainMenuSection::Git, w, cx);
                }
            }))
            .dropdown_menu(move |mut menu, _, cx| {
                let unshallow = owner
                    .upgrade()
                    .and_then(|owner| owner.read(cx).main_menu_unshallow.clone());
                for &action in GitCommand::ALL {
                    if action == GitCommand::Unshallow && unshallow.is_none() {
                        continue;
                    }
                    let owner = owner.clone();
                    let unshallow = unshallow.clone();
                    menu = menu.item(
                        PopupMenuItem::new(t(action.label().0))
                            .action(Box::new(action))
                            .disabled(disabled)
                            .on_click(move |_, window, cx| {
                                let _ = owner.update(cx, |s, cx| {
                                    s.invoke_git_command(action, unshallow.clone(), window, cx)
                                });
                            }),
                    );
                }
                menu.action_context(origin.clone()).select_first()
            })
            .open(self.main_menu_popup == Some(MainMenuSection::Git))
            .clear_on_close(true)
            .on_open_change(move |open, _, cx| {
                let _ = git_lifecycle.update(cx, |s, cx| {
                    s.main_menu_changed(MainMenuSection::Git, *open, cx)
                });
            });
        h_flex()
            .id("main-menu-groups")
            .on_action(
                cx.listener(|s, _: &gpui_kit::base::actions::SelectLeft, w, cx| {
                    s.cycle_main_menu(w, cx)
                }),
            )
            .on_action(
                cx.listener(|s, _: &gpui_kit::base::actions::SelectRight, w, cx| {
                    s.cycle_main_menu(w, cx)
                }),
            )
            .gap_1()
            .child(titlebar_menu(navigation))
            .child(titlebar_menu(git))
            .into_any_element()
    }

    fn main_menu_changed(&mut self, section: MainMenuSection, open: bool, cx: &mut Context<Self>) {
        if open {
            self.main_menu_popup = Some(section);
            cx.notify();
        } else if self.main_menu_popup == Some(section) {
            self.close_main_menu(cx);
        }
    }

    fn switch_main_menu(
        &mut self,
        section: MainMenuSection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.main_menu_popup.is_some_and(|active| active != section) {
            self.main_menu_popup = Some(section);
            if let Some(origin) = self.main_menu_origin.as_ref() {
                origin.focus(window, cx);
            }
            cx.notify();
        }
    }

    fn cycle_main_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(section) = self.main_menu_popup {
            self.switch_main_menu(
                match section {
                    MainMenuSection::Navigate => MainMenuSection::Git,
                    MainMenuSection::Git => MainMenuSection::Navigate,
                },
                window,
                cx,
            );
            cx.stop_propagation();
        }
    }

    pub(super) fn close_main_menu(&mut self, cx: &mut Context<Self>) {
        self.main_menu_popup = None;
        self.main_menu_origin = None;
        self.main_menu_unshallow = None;
        cx.notify();
    }

    pub(super) fn project_menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let owner = cx.entity().downgrade();
        let name = self
            .repo
            .path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        titlebar_menu_button("project-menu")
            .ghost()
            .min_w_0()
            .flex_shrink_1()
            .max_w(px(340.))
            .disabled(self.operation.busy() || self.settings_open)
            .tooltip(
                self.repo
                    .path
                    .to_string_lossy()
                    .trim_start_matches("\\\\?\\")
                    .to_owned(),
            )
            .accessibility_label(format!("{}: {}", t("Project"), name))
            .child(
                h_flex()
                    .min_w_0()
                    .gap_2()
                    .items_center()
                    .child(project_avatar(&self.repo.path, 20.))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(cx.theme().font_size)
                            .font_weight(FontWeight::NORMAL)
                            .child(name),
                    )
                    .child(
                        jb_icon("chevronDown_dark.svg")
                            .size(px(10.))
                            .flex_shrink_0(),
                    ),
            )
            .dropdown_menu(move |menu, window, cx| {
                let Some(view) = owner.upgrade() else {
                    return menu;
                };
                view.read(cx)
                    .project_picker(menu, owner.clone(), window, cx)
            })
            .map(titlebar_menu)
    }
    pub(super) fn toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let toolbar = h_flex()
            .relative()
            .h_full()
            .items_center()
            .flex_shrink_0()
            .text_size(cx.theme().font_size)
            .w_full()
            .pr_3()
            .gap_2()
            .bg(rgb(crate::ui_theme::palette(cx).shell))
            .child(project_header_tint(&self.repo.path, cx))
            .child(
                div()
                    .w(px(46.))
                    .h_full()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(gpui_kit::img(crate::assets::APP_ICON).size(px(20.))),
            )
            .child(self.main_menu(cx));
        if self.main_menu_popup.is_some() {
            return toolbar.child(div().flex_1()).child(self.titlebar_tools(cx));
        }
        toolbar
            .child(self.project_menu(cx))
            .child(
                titlebar_button("update-project")
                    .ghost()
                    .icon(jb_icon("update_dark.svg"))
                    .icon_size(px(20.))
                    .tooltip(crate::keymap::hint(
                        t("Update Project"),
                        "Review",
                        &GitCommand::Update,
                        cx,
                    ))
                    .accessibility_label(t("Update Project"))
                    .disabled(self.operation.busy() || self.settings_open)
                    .on_click(cx.listener(|s, _, w, cx| s.open_project_update(w, cx))),
            )
            .child(
                titlebar_button("push")
                    .ghost()
                    .icon(jb_icon("push_dark.svg").size(px(16.)))
                    .icon_size(px(20.))
                    .tooltip(crate::keymap::hint(
                        t("Push"),
                        "Review",
                        &GitCommand::Push,
                        cx,
                    ))
                    .accessibility_label(t("Push"))
                    .disabled(self.operation.busy() || self.settings_open)
                    .on_click(cx.listener(|s, _, w, cx| s.open_push(w, cx))),
            )
            .child(self.repository_branch_menu(cx))
            .when(self.revert_saved_available, |v| {
                v.child(
                    titlebar_button("revert-saved-recovery")
                        .label(t("Saved Revert Changes"))
                        .disabled(self.operation.busy() || self.settings_open)
                        .on_click(cx.listener(|s, _, w, cx| s.open_revert_saved(w, cx))),
                )
            })
            .when(self.revert_recovery_available, |v| {
                v.child(
                    titlebar_button("saved-revert-queue")
                        .label(t("Saved Revert Queue"))
                        .disabled(self.operation.busy() || self.settings_open)
                        .on_click(cx.listener(|s, _, w, cx| s.open_revert_queue(w, cx))),
                )
            })
            .when(self.merge_recovery_available, |v| {
                v.child(
                    titlebar_button("merge-saved-recovery")
                        .label(t("Saved Merge Changes"))
                        .disabled(self.operation.busy() || self.settings_open)
                        .on_click(cx.listener(|s, _, w, cx| s.open_merge_recovery(w, cx))),
                )
            })
            .when_some(
                self.operation_state
                    .as_ref()
                    .filter(|s| {
                        matches!(
                            s.operation,
                            plico::operation_state::Operation::CherryPick
                                | plico::operation_state::Operation::Revert
                        )
                    })
                    .map(|s| (s.operation, !s.conflicts.is_empty())),
                |v, (kind, conflicts)| {
                    let pick = kind == plico::operation_state::Operation::CherryPick;
                    v.child(
                        titlebar_button("continue-sequence")
                            .primary()
                            .label(t(if pick {
                                "Continue Cherry-pick"
                            } else {
                                "Continue Revert"
                            }))
                            .disabled(conflicts || self.operation.busy() || self.settings_open)
                            .on_click(
                                cx.listener(move |s, _, w, cx| {
                                    s.start_sequence(kind, false, w, cx)
                                }),
                            ),
                    )
                    .child(
                        titlebar_button("abort-sequence")
                            .label(t(if pick {
                                "Abort Cherry-pick"
                            } else {
                                "Abort Revert"
                            }))
                            .disabled(self.operation.busy() || self.settings_open)
                            .on_click(cx.listener(move |s, _, w, cx| {
                                s.confirm_abort_sequence(kind, w, cx)
                            })),
                    )
                },
            )
            .when(self.project_has_conflicts(cx), |v| {
                v.child(
                    titlebar_button("resolve-conflicts")
                        .label(t("Resolve Conflicts…"))
                        .disabled(self.operation.busy() || self.settings_open)
                        .on_click(cx.listener(|s, _, w, cx| s.open_conflicts(w, cx))),
                )
            })
            .when(!self.merge_roots(cx).is_empty(), |v| {
                v.when(!self.project_has_conflicts(cx), |v| {
                    v.child(
                        titlebar_button("complete-merge")
                            .primary()
                            .label(t("Complete Merge"))
                            .disabled(self.operation.busy() || self.settings_open)
                            .on_click(cx.listener(|s, _, w, cx| {
                                s.choose_merge_root(plico::merge_operation::Action::Commit, w, cx)
                            })),
                    )
                })
                .child(
                    titlebar_button("abort-merge")
                        .label(t("Abort Merge"))
                        .disabled(self.operation.busy() || self.settings_open)
                        .on_click(cx.listener(|s, _, w, cx| {
                            s.choose_merge_root(plico::merge_operation::Action::Abort, w, cx)
                        })),
                )
            })
            .when(!self.rebase_roots(cx).is_empty(), |v| {
                v.child(
                    titlebar_button("continue-rebase")
                        .primary()
                        .label(t("Continue Rebase"))
                        .disabled(self.operation.busy() || self.settings_open)
                        .on_click(cx.listener(|s, _, w, cx| s.choose_rebase_root(false, w, cx))),
                )
                .child(
                    titlebar_button("abort-rebase")
                        .label(t("Abort Rebase"))
                        .disabled(self.operation.busy() || self.settings_open)
                        .on_click(cx.listener(|s, _, w, cx| s.choose_rebase_root(true, w, cx))),
                )
            })
            .child(div().flex_1())
            .child(self.titlebar_tools(cx))
    }

    fn titlebar_tools(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let search = titlebar_tool("title-search", "search_dark.svg", cx)
            .tooltip(crate::keymap::hint(
                t("Search Everywhere"),
                "Review",
                &SearchEverywhere,
                cx,
            ))
            .accessibility_label(t("Search Everywhere"))
            .disabled(self.settings_open)
            .on_click(cx.listener(|s, _, w, cx| s.open_search(true, w, cx)));
        let settings = titlebar_tool("settings", "settings_dark.svg", cx)
            .tooltip(crate::keymap::hint(
                t("Settings"),
                "Review",
                &OpenSettings,
                cx,
            ))
            .accessibility_label(t("Settings"))
            .on_click(cx.listener(|s, _, w, cx| s.open_settings(w, cx)));
        h_flex()
            .flex_shrink_0()
            .when(self.main_menu_popup.is_some(), |row| row.opacity(0.5))
            .child(search)
            .child(settings)
    }
    pub(super) fn left_tool_windows(&self, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(view) = &self.project_view {
            view.update(cx, |v, _| {
                v.set_project_showing(self.project_visible && !self.comparison_visible)
            });
        }
        if self.comparison_visible {
            return div()
                .size_full()
                .children(self.comparison.clone())
                .into_any_element();
        }
        if self.project_visible {
            let source = self
                .active_file_index()
                .and_then(|i| self.file_tabs.get(i))
                .map(|tab| tab.read(cx).path.clone())
                .or_else(|| {
                    self.active_diff_index()
                        .and_then(|i| self.tabs.get(i))
                        .map(|tab| tab.read(cx).target.change().path.clone())
                });
            if let Some(view) = &self.project_view {
                view.update(cx, |v, cx| v.set_current_source(source, cx));
            }
            return div()
                .size_full()
                .children(self.project_view.clone())
                .into_any_element();
        }
        v_flex()
            .size_full()
            .min_h_0()
            .bg(rgb(crate::ui_theme::palette(cx).panel))
            .child(
                h_flex()
                    .h(tab_strip_height(cx))
                    .flex_shrink_0()
                    .px_2()
                    .gap_1()
                    .border_b_1()
                    .border_color(rgb(crate::ui_theme::palette(cx).border))
                    .child(
                        islands_tab("commit-content-tab", self.local_visible, cx)
                            .child(t("Commit"))
                            .on_click(cx.listener(|s, _, w, cx| s.open_local(w, cx))),
                    )
                    .child(
                        islands_tab("stash-content-tab", self.stash_open, cx)
                            .child(t("Stash"))
                            .on_click(cx.listener(|s, _, w, cx| s.open_stashes(w, cx))),
                    )
                    .child(div().flex_1())
                    .child(
                        Button::new("commit-window-hide")
                            .ghost()
                            .small()
                            .icon(jb_icon("hideToolWindow_dark.svg"))
                            .tooltip(t("Hide"))
                            .on_click(cx.listener(|s, _, _, cx| {
                                s.local_visible = false;
                                s.stash_open = false;
                                cx.notify();
                            })),
                    ),
            )
            .child(div().flex_1().min_h_0().child(if self.local_visible {
                div()
                    .size_full()
                    .children(self.local_view.clone())
                    .into_any_element()
            } else {
                div()
                    .size_full()
                    .children(self.stash_view.clone())
                    .into_any_element()
            }))
            .into_any_element()
    }
    fn select_log_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_settings(cx);
        self.leave_diff_tab(cx);
        self.focus.focus(window, cx);
        if self.local {
            self.local = false;
            self.refresh(false, cx);
        }
    }

    pub(super) fn git_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let log_menu_owner = cx.entity().downgrade();
        let active = self.editor_tabs.active();
        let selected = self
            .editor_tabs
            .order()
            .iter()
            .position(|id| Some(*id) == active)
            .map_or(0, |index| index + 1);
        let more = self
            .tab_strip
            .layout
            .get()
            .is_some_and(|layout| layout.more);
        let mut entries = Vec::new();
        if more {
            entries.push((None, t("Log").to_owned(), TabIcon::Action("vcs_dark.svg")));
        }
        let tabs = self
            .tab_strip
            .viewport(active, selected)
            .child(
                islands_tab(
                    "log-tab",
                    !self.local
                        && self.active_diff_index().is_none()
                        && self.active_file_index().is_none()
                        && self.active_branch_compare_index().is_none(),
                    cx,
                )
                .child(jb_icon("vcs_dark.svg"))
                .child(t("Log"))
                .on_click(cx.listener(|s, _, w, cx| s.select_log_tab(w, cx)))
                .context_menu(move |menu, _, cx| {
                    log_menu_owner
                        .update(cx, |s, cx| s.editor_tab_menu(menu, None, cx))
                        .unwrap()
                }),
            )
            .children(self.editor_tabs.order().iter().filter_map(|id| {
                if let Some((index, tab)) = self
                    .file_tabs
                    .iter()
                    .enumerate()
                    .find(|(_, tab)| tab.entity_id() == *id)
                {
                    let preview = tab.read(cx).preview;
                    let file = tab.read(cx);
                    let path = file.root().join(&file.path).to_string_lossy().into_owned();
                    let menu_owner = cx.entity().downgrade();
                    let tab_id = tab.entity_id();
                    let name = tab
                        .read(cx)
                        .path
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned();
                    let name = if tab.read(cx).dirty(cx) {
                        format!("{name} •")
                    } else {
                        name
                    };
                    let name = if tab.read(cx).history {
                        format!("{}: {name}", t("History"))
                    } else {
                        name
                    };
                    if more {
                        entries.push((
                            Some(tab_id),
                            name.clone(),
                            TabIcon::File(file_icon(&file.path, cx)),
                        ));
                    }
                    Some(
                        islands_tab(
                            ("file-tab", index),
                            self.active_file_index() == Some(index),
                            cx,
                        )
                        .min_w_0()
                        .max_w_full()
                        .child(
                            img(file_icon(&tab.read(cx).path, cx))
                                .size(px(16.))
                                .flex_shrink_0(),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .max_w(px(200.))
                                .truncate()
                                .id(("file-tab-name", index))
                                .tooltip(move |w, cx| Tooltip::new(path.clone()).build(w, cx))
                                .when(preview, |d| d.italic())
                                .child(name),
                        )
                        .on_click(cx.listener(move |s, event: &ClickEvent, w, cx| {
                            let Some(index) =
                                s.file_tabs.iter().position(|tab| tab.entity_id() == tab_id)
                            else {
                                return;
                            };
                            s.cancel_project_preview(cx);
                            if event.click_count() == 2 {
                                s.file_tabs[index].update(cx, |tab, _| tab.preview = false);
                            }
                            if s.active_file_index() == Some(index) {
                                s.file_tabs[index].update(cx, |tab, cx| tab.focus_viewer(w, cx));
                            } else {
                                let from = s.review_place(cx);
                                s.leave_diff_tab(cx);
                                s.editor_tabs.activate(s.file_tabs[index].entity_id());
                                s.file_tabs[index].update(cx, |tab, cx| tab.activate(cx));
                                s.record_review_navigation(from, cx);
                            }
                            cx.notify();
                        }))
                        .child(
                            Button::new(("close-file", index))
                                .flex_shrink_0()
                                .ghost()
                                .small()
                                .w(px(16.))
                                .h(px(16.))
                                .icon(jb_icon("closeSmall.svg"))
                                .tooltip(t("Close file"))
                                .on_click(cx.listener(move |s, _, w, cx| {
                                    cx.stop_propagation();
                                    if let Some(index) =
                                        s.file_tabs.iter().position(|tab| tab.entity_id() == tab_id)
                                    {
                                        s.close_file_tab(index, w, cx);
                                    }
                                })),
                        )
                        .context_menu(move |menu, _, cx| {
                            menu_owner
                                .update(cx, |s, cx| s.editor_tab_menu(menu, Some(tab_id), cx))
                                .unwrap()
                        }),
                    )
                } else if let Some((index, tab)) = self
                    .tabs
                    .iter()
                    .enumerate()
                    .find(|(_, tab)| tab.entity_id() == *id)
                {
                    let caption = tab.read(cx).caption();
                    let menu_owner = cx.entity().downgrade();
                    let tab_id = tab.entity_id();
                    if more {
                        entries.push((
                            Some(tab_id),
                            caption.clone(),
                            TabIcon::Action("diff_dark.svg"),
                        ));
                    }
                    Some(
                        islands_tab(
                            ("diff-tab", index),
                            self.active_diff_index() == Some(index),
                            cx,
                        )
                        .min_w_0()
                        .max_w_full()
                        .child(jb_icon("diff_dark.svg").flex_shrink_0())
                        .child(div().min_w_0().max_w(px(280.)).truncate().child(caption))
                        .on_click(cx.listener(move |s, _, w, cx| {
                            if s.editor_tabs.active() != Some(tab_id) {
                                let from = s.review_place(cx);
                                s.activate_editor_neighbor(Some(tab_id), w, cx);
                                s.record_review_navigation(from, cx);
                            } else {
                                s.focus_after_diff(w, cx);
                            }
                        }))
                        .child(
                            Button::new(("close-diff", index))
                                .flex_shrink_0()
                                .ghost()
                                .small()
                                .w(px(16.))
                                .h(px(16.))
                                .icon(jb_icon("closeSmall.svg"))
                                .tooltip(t("Close diff · Esc"))
                                .on_click(cx.listener(move |s, _, w, cx| {
                                    cx.stop_propagation();
                                    if let Some(index) =
                                        s.tabs.iter().position(|tab| tab.entity_id() == tab_id)
                                    {
                                        s.close_diff_tab_from_header(index, w, cx);
                                    }
                                })),
                        )
                        .context_menu(move |menu, _, cx| {
                            menu_owner
                                .update(cx, |s, cx| s.editor_tab_menu(menu, Some(tab_id), cx))
                                .unwrap()
                        }),
                    )
                } else if let Some((index, tab)) = self
                    .branch_compare_tabs
                    .iter()
                    .enumerate()
                    .find(|(_, tab)| tab.entity_id() == *id)
                {
                    let tab_id = tab.entity_id();
                    let owner = cx.entity().downgrade();
                    let pair = &tab.read(cx).pair;
                    let caption = format!(
                        "{}: {} / {}",
                        if i18n::is_chinese() {
                            "比较"
                        } else {
                            "Compare"
                        },
                        pair.first_ref
                            .trim_start_matches("refs/heads/")
                            .trim_start_matches("refs/remotes/"),
                        pair.second_ref
                            .trim_start_matches("refs/heads/")
                            .trim_start_matches("refs/remotes/")
                    );
                    if more {
                        entries.push((
                            Some(tab_id),
                            caption.clone(),
                            TabIcon::Action("vcs_dark.svg"),
                        ));
                    }
                    Some(
                        islands_tab(
                            ("branch-compare-tab", index),
                            self.active_branch_compare_index() == Some(index),
                            cx,
                        )
                        .min_w_0()
                        .max_w_full()
                        .child(jb_icon("vcs_dark.svg").flex_shrink_0())
                        .child(div().min_w_0().max_w(px(280.)).truncate().child(caption))
                        .on_click(cx.listener(move |s, _, w, cx| {
                            s.activate_editor_neighbor(Some(tab_id), w, cx)
                        }))
                        .child(
                            Button::new(("close-branch-compare", index))
                                .flex_shrink_0()
                                .ghost()
                                .small()
                                .w(px(16.))
                                .h(px(16.))
                                .icon(jb_icon("closeSmall.svg"))
                                .tooltip(t("Close"))
                                .on_click(cx.listener(move |s, _, w, cx| {
                                    cx.stop_propagation();
                                    s.close_editor_ids(vec![tab_id], Some(tab_id), w, cx);
                                })),
                        )
                        .context_menu(move |menu, _, cx| {
                            owner
                                .update(cx, |s, cx| s.editor_tab_menu(menu, Some(tab_id), cx))
                                .unwrap()
                        }),
                    )
                } else {
                    None
                }
            }));
        h_flex()
            .h(tab_strip_height(cx))
            .flex_shrink_0()
            .min_w_0()
            .px(px(6.))
            .gap(px(TAB_GAP))
            .bg(rgb(crate::ui_theme::palette(cx).panel))
            .rounded_t(px(10.))
            .border_b_1()
            .border_color(rgb(crate::ui_theme::palette(cx).border))
            .child(tabs)
            .when(more, |bar| {
                let owner = cx.entity().downgrade();
                let scroll = self.tab_strip.scroll.clone();
                bar.child(
                    Button::new("editor-tabs-more")
                        .ghost()
                        .small()
                        .w(px(MORE_WIDTH))
                        .flex_shrink_0()
                        .icon(jb_icon("chevronDown_dark.svg"))
                        .dropdown_menu(move |menu, _, _| {
                            let mut menu = menu.scrollable(true).max_h(px(320.)).max_w(px(440.));
                            let mut left_group = false;
                            let viewport = scroll.bounds();
                            let x = scroll.offset().x;
                            for (index, (id, caption, icon)) in entries.iter().enumerate() {
                                let Some(tab) = scroll.bounds_for_item(index) else {
                                    continue;
                                };
                                let left = tab.left() + x < viewport.left() - px(10.);
                                if !left && tab.right() + x <= viewport.right() + px(10.) {
                                    continue;
                                }
                                if left_group && !left {
                                    menu = menu.separator();
                                }
                                left_group = left;
                                let owner = owner.clone();
                                let id = *id;
                                menu = menu.item(icon.menu_item(caption.clone()).on_click(
                                    move |_, w, cx| {
                                        let _ = owner.update(cx, |s, cx| {
                                            s.cancel_project_preview(cx);
                                            if let Some(id) = id {
                                                if !s.editor_tabs.order().contains(&id) {
                                                    return;
                                                }
                                                let from = s.review_place(cx);
                                                s.activate_editor_neighbor(Some(id), w, cx);
                                                s.record_review_navigation(from, cx);
                                            } else {
                                                s.select_log_tab(w, cx);
                                            }
                                            cx.notify();
                                        });
                                    },
                                ));
                            }
                            menu.select_first()
                        }),
                )
            })
            .children(
                self.active_file_index()
                    .and_then(|i| self.file_tabs.get(i))
                    .and_then(|tab| tab.update(cx, |tab, cx| tab.file_toolbar(cx)))
                    .map(|toolbar| h_flex().flex_shrink_0().child(toolbar)),
            )
    }
}

#[cfg(all(test, feature = "desktop-tests"))]
mod tests {
    extern crate gpui_kit as gpui;
    use super::*;
    use core::prelude::v1::test;
    use gpui::{base::test_support::find, component::Root};

    fn settle(cx: &mut gpui::VisualTestContext) {
        cx.run_until_parked();
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(350));
        cx.run_until_parked();
        cx.update(|w, cx| w.draw(cx).clear(cx));
    }

    fn mount(cx: &mut gpui::TestAppContext) -> (Entity<Review>, &mut gpui::VisualTestContext) {
        cx.update(gpui::component::init);
        cx.update(crate::ui::init);
        let mut review = None;
        let (_, cx) = cx.add_window_view(|w, cx| {
            let view = cx.new(|cx| Review::new(PathBuf::new(), 100, None, w, cx));
            review = Some(view.clone());
            Root::new(view, w, cx)
        });
        let review = review.unwrap();
        cx.update(|w, cx| {
            review.update(cx, |s, cx| {
                s.welcome = false;
                s.repo = Repository::new("demo");
                s.recent_projects = (0..20)
                    .map(|i| PathBuf::from(format!("{}project-{i}", "long-directory/".repeat(16))))
                    .collect();
                s.focus.focus(w, cx);
                cx.notify();
            })
        });
        settle(cx);
        (review, cx)
    }

    fn click(cx: &mut gpui::VisualTestContext, name: &'static str) {
        let point = cx.update(|w, _| find(w, &[], &name.into()).unwrap().bounds().center());
        cx.simulate_click(point, Default::default());
        settle(cx);
    }

    #[gpui::test]
    fn editor_tabs_reveal_selection_and_keep_close_button_before_file_tools(
        cx: &mut gpui::TestAppContext,
    ) {
        let (review, cx) = mount(cx);
        cx.simulate_resize(size(px(760.), px(720.)));
        cx.update(|_, cx| {
            review.update(cx, |s, cx| {
                for i in 0..5 {
                    let name = format!("applyVariableBindings-{}-{i}.test.ts", "long".repeat(10));
                    let tab =
                        cx.new(|_| crate::project_view::FileTab::new(PathBuf::new(), name.into()));
                    s.insert_editor_tab(tab.entity_id());
                    s.editor_tabs.activate(tab.entity_id());
                    s.file_tabs.push(tab);
                }
                cx.notify();
            })
        });
        let check = |cx: &mut gpui::VisualTestContext, index: usize| {
            // Allow the first layout to reserve More and the next one to reveal the tab.
            settle(cx);
            for _ in 0..2 {
                cx.update(|w, cx| {
                    w.simulate_next_frame(cx);
                    w.draw(cx).clear(cx);
                });
            }
            cx.update(|w, cx| {
                let s = review.read(cx);
                assert_eq!(s.active_file_index(), Some(index));
                let scroll = &s.tab_strip.scroll;
                let viewport = scroll.bounds();
                let tab = scroll.bounds_for_item(index + 1).unwrap();
                let x = scroll.offset().x;
                assert!(tab.left() + x >= viewport.left() - px(1.));
                assert!(tab.right() + x <= viewport.right() + px(1.));
                let close = find(w, &[], &("close-file", index).into())
                    .unwrap()
                    .bounds();
                let reload = find(w, &[], &"reload-file".into()).unwrap().bounds();
                assert!(close.size.width >= px(16.));
                assert!(close.left() >= viewport.left() && close.right() <= viewport.right());
                assert!(viewport.right() <= reload.left());
                close.center()
            })
        };
        check(cx, 4);
        click(cx, "editor-tabs-more");
        cx.update(|w, _| assert!(find(w, &[], &"popup-menu".into()).is_some()));
        cx.simulate_keystrokes("escape");
        settle(cx);
        cx.simulate_resize(size(px(310.), px(720.)));
        let close = check(cx, 4);
        cx.simulate_click(close, Default::default());
        check(cx, 3);
        click(cx, "editor-tabs-more");
        cx.simulate_keystrokes("down enter");
        check(cx, 0);
        cx.simulate_resize(size(px(1900.), px(720.)));
        check(cx, 0);
        cx.update(|w, cx| {
            assert_eq!(review.read(cx).tab_strip.scroll.offset().x, px(0.));
            assert!(find(w, &[], &"editor-tabs-more".into()).is_none());
        });
    }

    #[gpui::test]
    fn titlebar_tools_keep_full_targets_and_open_their_own_dialogs(cx: &mut gpui::TestAppContext) {
        let (review, cx) = mount(cx);
        cx.update(|w, _| {
            let search = find(w, &[], &"title-search".into()).unwrap().bounds();
            let settings = find(w, &[], &"settings".into()).unwrap().bounds();
            assert_eq!(search.size, size(px(34.), px(32.)));
            assert_eq!(settings.size, search.size);
            assert_eq!(settings.center() - search.center(), point(px(34.), px(0.)));
        });
        click(cx, "title-search");
        cx.update(|w, cx| {
            assert!(w.has_active_dialog(cx));
            assert!(!review.read(cx).settings_open);
        });
        cx.simulate_keystrokes("escape");
        settle(cx);
        click(cx, "settings");
        assert!(review.read_with(cx, |s, _| s.settings_open));
        cx.simulate_keystrokes("escape");
        settle(cx);
        assert!(!review.read_with(cx, |s, _| s.settings_open));
    }

    #[gpui::test]
    fn hamburger_opens_a_popup_and_restores_focus(cx: &mut gpui::TestAppContext) {
        let (review, cx) = mount(cx);
        for by_keyboard in [false, true] {
            if by_keyboard {
                cx.simulate_keystrokes("alt-\\");
                settle(cx);
            } else {
                click(cx, "main-menu");
            }
            for (key, section) in [
                (None, MainMenuSection::Navigate),
                (Some("down down"), MainMenuSection::Navigate),
                (Some("right"), MainMenuSection::Git),
                (Some("left"), MainMenuSection::Navigate),
            ] {
                if let Some(key) = key {
                    cx.simulate_keystrokes(key);
                    settle(cx);
                }
                cx.update(|w, cx| {
                    assert!(review.read(cx).main_menu_popup == Some(section));
                    let popup = find(w, &[], &"popup-menu".into()).unwrap();
                    assert!(popup.visible());
                    let first_enabled = if section == MainMenuSection::Navigate {
                        3usize
                    } else {
                        0
                    };
                    assert_eq!(
                        find(w, popup.path(), &first_enabled.into())
                            .unwrap()
                            .selected(),
                        Some(true)
                    );
                });
            }
            cx.simulate_keystrokes("escape");
            settle(cx);
            cx.update(|w, cx| {
                assert!(review.read(cx).main_menu_popup.is_none());
                assert!(review.read(cx).focus.is_focused(w));
                assert!(find(w, &[], &"popup-menu".into()).is_none());
            });
        }
    }

    #[gpui::test]
    fn project_picker_limits_long_paths_and_welcome_keeps_rows_full_height(
        cx: &mut gpui::TestAppContext,
    ) {
        let (review, cx) = mount(cx);
        click(cx, "project-menu");
        cx.simulate_keystrokes("alt-\\");
        settle(cx);
        assert!(review.read_with(cx, |s, _| s.main_menu_popup.is_none()));
        for width in [1280., 760.] {
            cx.simulate_resize(size(px(width), px(width * 0.7)));
            settle(cx);
            cx.update(|w, _| {
                let popup = find(w, &[], &"popup-menu".into()).unwrap();
                assert!(popup.bounds().right() <= w.viewport_size().width);
                assert!(popup.bounds().size.height <= w.viewport_size().height * 0.75 + px(2.));
                assert!(popup.bounds().size.width > px(360.));
            });
        }
        cx.simulate_keystrokes("escape");
        settle(cx);
        cx.update(|_, cx| {
            review.update(cx, |s, cx| {
                s.welcome = true;
                cx.notify();
            })
        });
        settle(cx);
        review.read_with(cx, |s, _| {
            let scroll = &s.recent_projects_scroll;
            assert!(scroll.max_offset().y > px(0.));
            assert_eq!(scroll.max_offset().x, px(0.));
            assert_eq!(scroll.bounds_for_item(0).unwrap().size.height, px(52.));
        });
    }
}
