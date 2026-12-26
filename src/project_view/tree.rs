use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum DirectoryLoad {
    Chain,
    Recursive,
    More,
}

#[derive(Default)]
pub(super) struct LeafCache {
    known: BTreeMap<PathBuf, bool>,
    probe: Option<Task<()>>,
    cancel: Cancel,
}

impl Drop for LeafCache {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

impl ProjectView {
    pub(super) fn toggle_folder(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if self.empty(&path) {
            return;
        }
        self.cancel_preview();
        if self.directories.contains_key(&path) || self.loading.as_ref() == Some(&path) {
            self.collapse(&path, cx);
        } else {
            self.load_directory(path, DirectoryLoad::Chain, cx);
        }
    }

    pub(super) fn empty(&self, path: &Path) -> bool {
        self.directories.get(path).map_or_else(
            || self.leaves.known.get(path) == Some(&true),
            |entries| entries.is_empty() && !self.cursors.contains_key(path),
        )
    }

    // The list supplies only visible rows. Don't stat the contents of every
    // sibling on each expansion, particularly for repositories on WSL.
    pub(super) fn probe_visible(&mut self, range: std::ops::Range<usize>, cx: &mut Context<Self>) {
        if self.leaves.probe.is_some() {
            return;
        }
        let paths = self.rows[range]
            .iter()
            .filter(|(e, _, more)| {
                !more
                    && e.kind == Kind::Directory
                    && !self.directories.contains_key(&e.path)
                    && !self.leaves.known.contains_key(&e.path)
                    && self.loading.as_ref() != Some(&e.path)
            })
            .take(32)
            .map(|(e, _, _)| e.path.clone())
            .collect::<Vec<_>>();
        if paths.is_empty() {
            return;
        }
        let token = self.leaves.cancel.clone();
        let root = self.root.clone();
        self.leaves.probe = Some(cx.spawn(async move |this, cx| {
            let results = cx
                .background_spawn(async move {
                    let project = Project::new(root).ok();
                    paths
                        .into_iter()
                        .take_while(|_| !token.cancelled())
                        .map(|path| {
                            let empty = project.as_ref().is_some_and(|p| {
                                p.is_empty_directory(&path, &token).unwrap_or(false)
                            });
                            (path, empty)
                        })
                        .collect::<Vec<_>>()
                })
                .await;
            let _ = this.update(cx, |s, cx| {
                s.leaves.known.extend(results);
                s.leaves.probe = None;
                cx.notify();
            });
        }));
    }

    pub(super) fn closed_branches(&self, selected: &Path) -> Vec<PathBuf> {
        self.rows
            .iter()
            .filter(|(e, _, more)| {
                !more
                    && e.kind == Kind::Directory
                    && e.path.starts_with(selected)
                    && !self.directories.contains_key(&e.path)
                    && !self.empty(&e.path)
            })
            .map(|(e, _, _)| e.path.clone())
            .collect()
    }

    pub(super) fn accept_expansion(
        &mut self,
        mut tree: project_files::RefreshedTree,
        path: &Path,
        more: bool,
    ) {
        self.error = tree.error.map(directory_error_text).or_else(|| {
            if tree.limited {
                Some("Collapse folders before loading more entries".into())
            } else if tree.paused {
                Some("Expand again to continue".into())
            } else {
                None
            }
        });
        let mut first_new = None;
        if more && let Some(entries) = tree.directories.remove(path) {
            first_new = entries.first().map(|e| e.path.clone());
            self.cursors.remove(path);
            self.directories
                .entry(path.to_owned())
                .or_default()
                .extend(entries);
        }
        self.directories.extend(tree.directories);
        self.cursors.extend(tree.cursors);
        self.rebuild();
        if let Some(first) = first_new
            && let Some(index) = self
                .rows
                .iter()
                .position(|(e, _, more)| !more && e.path == first)
        {
            self.active = index;
            self.scroll.scroll_to_item(index, ScrollStrategy::Top);
        }
    }

    fn selected_folder(&self) -> Option<&Path> {
        let (entry, _, more) = self.rows.get(self.active)?;
        (!more && entry.kind == Kind::Directory && !self.empty(&entry.path))
            .then_some(entry.path.as_path())
    }

    pub(super) fn horizontal(&mut self, right: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some((entry, depth, more)) = self.rows.get(self.active) else {
            return;
        };
        if right {
            if *more {
                self.open(cx);
            } else if self.selected_folder().is_some() {
                if self.directories.contains_key(&entry.path) {
                    self.step(true, window, cx);
                } else if self.loading.as_ref() != Some(&entry.path) {
                    self.open(cx);
                }
            }
        } else if !more
            && !self.empty(&entry.path)
            && (self.directories.contains_key(&entry.path)
                || self.loading.as_ref() == Some(&entry.path))
        {
            self.collapse(&entry.path.clone(), cx);
        } else if let Some(parent) = self.rows[..self.active]
            .iter()
            .rposition(|(_, d, _)| d < depth)
        {
            self.select(parent);
            self.cancel_preview();
            self.scroll.scroll_to_item(parent, ScrollStrategy::Top);
            cx.notify();
        }
    }

    fn toggle_single_click(&mut self, cx: &mut Context<Self>) {
        let enabled = !self.single_click;
        if let Err(error) = plico::layout_preferences::save_single_click_directories(enabled) {
            self.error = Some(Notice::Io(format!(
                "{}: {error}",
                t("Settings could not be saved")
            )));
        } else {
            self.single_click = enabled;
        }
        cx.notify();
    }

    pub(super) fn toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let owner = cx.entity().downgrade();
        let create_owner = owner.clone();
        let selected = self.entry();
        let follow = self.auto_follow;
        let single = self.single_click;
        let action = |id: &'static str, icon: &'static str, label: &'static str| {
            Button::new(id)
                .ghost()
                .small()
                .w(px(24.))
                .h(px(24.))
                .icon(Icon::default().path(icon))
                .icon_size(px(16.))
                .tooltip(t(label))
        };
        h_flex()
            .h(px(40.))
            .flex_shrink_0()
            .pl(px(12.))
            .pr(px(10.))
            .gap(px(2.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(t("Project")),
            )
            .child(
                action("project-new", "jb/add_dark.svg", "New")
                    .tooltip(crate::keymap::hint(
                        t("New"),
                        "ProjectBrowser",
                        &NewProjectItem,
                        cx,
                    ))
                    .disabled(selected.is_none())
                    .dropdown_menu(move |menu, _, _| {
                        if let Some(entry) = &selected {
                            operations::new_items(menu, &create_owner, entry)
                        } else {
                            menu
                        }
                    }),
            )
            .child(
                action("project-refresh", "jb/refresh_dark.svg", "Refresh")
                    .on_click(cx.listener(|s, _, _, cx| s.refresh(cx))),
            )
            .child(
                div()
                    .mx(px(3.))
                    .w(px(1.))
                    .h(px(18.))
                    .bg(rgb(crate::ui_theme::color(cx, 0x393b40, 0xdfe1e5))),
            )
            .child(
                action("project-locate", "jb/locate_dark.svg", "Select Opened File")
                    .disabled(self.current_source.is_none())
                    .on_click(cx.listener(|s, _, w, cx| s.reveal_current(w, cx))),
            )
            .child(
                action(
                    "project-expand-recursively",
                    "jb/expandAll_dark.svg",
                    "Expand Recursively",
                )
                .disabled(self.selected_folder().is_none() || self.loading.is_some())
                .on_click(cx.listener(|s, _, _, cx| {
                    if let Some(path) = s.selected_folder().map(Path::to_owned) {
                        s.cancel_preview();
                        s.load_directory(path, DirectoryLoad::Recursive, cx);
                    }
                })),
            )
            .child(
                action(
                    "project-collapse-all",
                    "jb/collapseAll_dark.svg",
                    "Collapse All",
                )
                .on_click(cx.listener(|s, _, _, cx| s.collapse_all(cx))),
            )
            .child(
                action(
                    "project-options",
                    "jb/moreVertical_dark.svg",
                    "View Options",
                )
                .dropdown_menu(move |menu, window, cx| {
                    let owner = owner.clone();
                    menu.submenu(t("Behavior"), window, cx, move |menu, _, _| {
                        let dirs = owner.clone();
                        let files = owner.clone();
                        menu.item(
                            PopupMenuItem::new(t("Open Directories with Single Click"))
                                .checked(single)
                                .on_click(move |_, _, cx| {
                                    let _ = dirs.update(cx, |s, cx| s.toggle_single_click(cx));
                                }),
                        )
                        .item(
                            PopupMenuItem::new(t("Always Select Opened File"))
                                .checked(follow)
                                .on_click(move |_, _, cx| {
                                    let _ = files.update(cx, |s, cx| s.toggle_auto_follow(cx));
                                }),
                        )
                    })
                }),
            )
            .child(
                action(
                    "project-hide",
                    "jb/hideToolWindow_dark.svg",
                    "Hide Project Window",
                )
                .on_click(cx.listener(|_, _, _, cx| cx.emit(HideProject))),
            )
    }
}
