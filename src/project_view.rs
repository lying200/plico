mod line_history;
mod navigation;
mod operations;
mod tree;
use gpui_kit::component::{
    Disableable as _, Icon, Selectable as _, Sizable as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Editor, EditorState, Position, RopeExt as _},
    menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenuItem},
    v_flex,
};
use gpui_kit::{prelude::FluentBuilder as _, *};
pub use line_history::{ShowLineCommit, ShowLineDiff};
use operations::Command;
pub(crate) use operations::Request as FileRequest;
use plico::project_files::operations::Action as FileAction;
use plico::{
    git::Cancel,
    i18n::t,
    project_files::{self, Entry, Kind, Project},
};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};
use tree::{DirectoryLoad, LeafCache};

actions!(
    project_browser,
    [
        Up,
        Down,
        First,
        Last,
        OpenFile,
        Expand,
        Collapse,
        NewProjectItem,
        CutProjectItems,
        CopyProjectItems,
        PasteProjectItems,
        CopyProjectItemTo,
        MoveProjectItemTo,
        RenameProjectItem,
        DeleteProjectItems,
        ShowFileHistory,
        ToggleLineHistory,
        ShowSelectionHistory,
        SaveFile,
        CollapseAll
    ]
);
pub struct FileSaved;
pub struct HistoryRequested {
    pub revision: Option<String>,
    pub path: PathBuf,
    pub selection: Option<plico::file_history::Selection>,
}
pub struct Open(pub PathBuf, pub bool, pub u64);
pub struct OpenRepository(pub PathBuf);
pub struct HideProject;
pub struct ProjectView {
    root: PathBuf,
    clipboard: Option<operations::Clipboard>,
    new_menu: Option<(Entity<gpui_kit::component::menu::PopupMenu>, Subscription)>,
    current_source: Option<PathBuf>,
    revealing: bool,
    auto_follow: bool,
    single_click: bool,
    leaves: LeafCache,
    follow_pending: bool,
    project_showing: bool,
    follow_task: Task<()>,
    preview_enabled: bool,
    preview_task: Task<()>,
    preview_generation: u64,
    directories: BTreeMap<PathBuf, Vec<Entry>>,
    rows: Vec<(Entry, usize, bool)>,
    cursors: BTreeMap<PathBuf, project_files::Cursor>,
    refresh_restore: Option<project_files::ExpansionState>,
    external_refresh_pending: bool,
    restore_selection: Option<(PathBuf, bool)>,
    active: usize,
    focus: FocusHandle,
    scroll: UniformListScrollHandle,
    loading: Option<PathBuf>,
    error: Option<Notice>,
    token: Cancel,
    generation: u64,
    task: Task<()>,
}
impl EventEmitter<Open> for ProjectView {}
impl EventEmitter<OpenRepository> for ProjectView {}
impl EventEmitter<HideProject> for ProjectView {}
impl Drop for ProjectView {
    fn drop(&mut self) {
        self.token.cancel();
    }
}
impl ProjectView {
    pub fn new(root: PathBuf, cx: &mut Context<Self>) -> Self {
        // CLI repositories may be relative. Resolve lexically without scanning
        // the filesystem or dereferencing a network/symlink path on the UI thread.
        let root = std::path::absolute(&root).unwrap_or(root);
        crate::keymap::init(cx);
        let mut s = Self {
            root,
            clipboard: None,
            new_menu: None,
            current_source: None,
            revealing: false,
            auto_follow: plico::layout_preferences::load_project_auto_follow(),
            single_click: plico::layout_preferences::load_single_click_directories(),
            leaves: LeafCache::default(),
            follow_pending: false,
            project_showing: false,
            follow_task: Task::ready(()),
            preview_enabled: plico::layout_preferences::load_file_preview(),
            preview_task: Task::ready(()),
            preview_generation: 0,
            directories: BTreeMap::new(),
            cursors: BTreeMap::new(),
            refresh_restore: None,
            external_refresh_pending: false,
            restore_selection: None,
            rows: vec![],
            active: 0,
            focus: cx.focus_handle(),
            scroll: UniformListScrollHandle::new(),
            loading: None,
            error: None,
            token: Cancel::default(),
            generation: 0,
            task: Task::ready(()),
        };
        s.rebuild();
        s.load_directory(PathBuf::new(), DirectoryLoad::Chain, cx);
        s
    }
    fn rebuild(&mut self) {
        fn walk(
            path: &Path,
            depth: usize,
            dirs: &BTreeMap<PathBuf, Vec<Entry>>,
            cursors: &BTreeMap<PathBuf, project_files::Cursor>,
            rows: &mut Vec<(Entry, usize, bool)>,
        ) {
            if let Some(entries) = dirs.get(path) {
                for entry in entries {
                    rows.push((entry.clone(), depth, false));
                    if entry.kind == Kind::Directory {
                        walk(&entry.path, depth + 1, dirs, cursors, rows);
                    }
                }
                if cursors.contains_key(path) {
                    rows.push((
                        Entry {
                            path: path.to_owned(),
                            kind: Kind::Directory,
                        },
                        depth,
                        true,
                    ));
                }
            }
        }
        let selected = self
            .rows
            .get(self.active)
            .map(|(e, _, more)| (e.path.clone(), *more));
        self.rows = vec![(
            Entry {
                path: PathBuf::new(),
                kind: Kind::Directory,
            },
            0,
            false,
        )];
        walk(
            Path::new(""),
            1,
            &self.directories,
            &self.cursors,
            &mut self.rows,
        );
        self.restore_path(selected);
    }
    fn restore_path(&mut self, selected: Option<(PathBuf, bool)>) {
        self.active = selected
            .and_then(|(mut path, more)| {
                if let Some(index) = self
                    .rows
                    .iter()
                    .position(|(e, _, m)| e.path == path && *m == more)
                {
                    return Some(index);
                }
                loop {
                    if let Some(index) =
                        self.rows.iter().position(|(e, _, m)| e.path == path && !*m)
                    {
                        return Some(index);
                    }
                    if !path.pop() {
                        return None;
                    }
                }
            })
            .unwrap_or(0);
    }
    fn select(&mut self, index: usize) {
        self.cancel_reveal();
        self.active = index;
        // A later explicit selection takes precedence over a failed refresh's
        // saved selection, even when it is the same visible fallback row.
        self.restore_selection = None;
    }
    pub(crate) fn refresh_external(&mut self, cx: &mut Context<Self>) {
        if self.loading.is_some() {
            self.external_refresh_pending = true;
        } else {
            self.refresh(cx);
        }
    }
    pub(crate) fn refresh(&mut self, cx: &mut Context<Self>) {
        self.cancel_reveal();
        self.revealing = false;
        self.external_refresh_pending = false;
        self.cancel_preview();
        self.token.cancel();
        self.generation += 1;
        self.token = Cancel::default();
        let generation = self.generation;
        let token = self.token.clone();
        let root = self.root.clone();
        let mut expanded = self.refresh_restore.take().unwrap_or_else(|| {
            let mut expanded: project_files::ExpansionState = self
                .directories
                .iter()
                .map(|(path, entries)| (path.clone(), entries.last().cloned()))
                .collect();
            // Refresh while the first page is still loading preserves the
            // requested expansion instead of mistaking it for a closed tree.
            if let Some(path) = &self.loading {
                expanded.entry(path.clone()).or_insert(None);
            }
            expanded
        });
        // A failed initial/root read has no directory state but must be retryable.
        if expanded.is_empty() && self.error.is_some() {
            expanded.insert(PathBuf::new(), None);
        }
        self.refresh_restore = Some(expanded.clone());
        if self.restore_selection.is_none() {
            self.restore_selection = self
                .rows
                .get(self.active)
                .map(|(e, _, more)| (e.path.clone(), *more));
        }
        self.loading = Some(PathBuf::new());
        self.error = None;
        self.task = cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    Project::new(root)?.refresh_expanded(
                        &expanded,
                        project_files::DISPLAY_NODE_LIMIT,
                        &token,
                    )
                })
                .await;
            let _ = this.update(cx, |s, cx| {
                if generation != s.generation {
                    return;
                }
                s.loading = None;
                s.leaves = LeafCache::default();
                match result {
                    Ok(tree) => {
                        s.directories = tree.directories;
                        s.cursors = tree.cursors;
                        s.error = tree.error.map(directory_error_text).or_else(|| {
                            tree.limited
                                .then(|| "Collapse folders before loading more entries".into())
                        });
                    }
                    Err(error) => {
                        s.directories.clear();
                        s.cursors.clear();
                        s.error = Some(directory_error_text(error));
                    }
                }
                s.rebuild();
                if let Some(selected) = s.restore_selection.clone() {
                    s.restore_path(Some(selected));
                }
                if s.error.is_none() {
                    s.refresh_restore = None;
                    s.restore_selection = None;
                }
                if std::mem::take(&mut s.external_refresh_pending) {
                    s.refresh(cx);
                }
                cx.notify();
            });
        });
        cx.notify();
    }
    fn load_directory(&mut self, path: PathBuf, mode: DirectoryLoad, cx: &mut Context<Self>) {
        self.cancel_reveal();
        if self.loading.as_ref() == Some(&path) {
            return;
        }
        let more = mode == DirectoryLoad::More;
        let closed = if mode == DirectoryLoad::Recursive {
            self.closed_branches(&path)
        } else {
            vec![path.clone()]
        };
        if closed.is_empty() {
            return;
        }
        let remaining = project_files::DISPLAY_NODE_LIMIT
            .saturating_sub(self.directories.values().map(Vec::len).sum());
        let cursor = if more {
            let Some(cursor) = self.cursors.get(&path).cloned() else {
                return;
            };
            Some(cursor)
        } else {
            None
        };
        self.refresh_restore = None;
        self.restore_selection = None;
        self.token.cancel();
        self.generation += 1;
        self.token = Cancel::default();
        let generation = self.generation;
        let token = self.token.clone();
        let root = self.root.clone();
        self.loading = Some(path.clone());
        self.error = None;
        self.task = cx.spawn(async move |this, cx| {
            let query = path.clone();
            let result = cx
                .background_spawn(async move {
                    let project = Project::new(root)?;
                    if let Some(cursor) = cursor {
                        let page = project.children_page(&query, Some(&cursor), &token)?;
                        let mut tree = project_files::RefreshedTree::default();
                        if page.entries.len() > remaining {
                            tree.limited = true;
                        } else {
                            if let Some(cursor) = page.next {
                                tree.cursors.insert(query.clone(), cursor);
                            }
                            tree.directories.insert(query, page.entries);
                        }
                        Ok(tree)
                    } else {
                        project.expand_folders(
                            closed,
                            mode == DirectoryLoad::Recursive,
                            remaining,
                            &token,
                        )
                    }
                })
                .await;
            let _ = this.update(cx, |s, cx| {
                if generation != s.generation {
                    return;
                }
                s.loading = None;
                match result {
                    Ok(tree) => s.accept_expansion(tree, &path, more),
                    Err(project_files::Error::ChangedDuringRead) => {
                        s.directories.retain(|p, _| !p.starts_with(&path));
                        s.cursors.retain(|p, _| !p.starts_with(&path));
                        s.rebuild();
                        s.error = Some("Folder changed. Refresh to reload its files.".into());
                    }
                    Err(e) => s.error = Some(error_text(e)),
                }
                if std::mem::take(&mut s.external_refresh_pending) {
                    s.refresh(cx);
                }
                cx.notify();
            });
        });
        cx.notify();
    }
    fn collapse(&mut self, path: &Path, cx: &mut Context<Self>) {
        self.cancel_reveal();
        self.revealing = false;
        self.refresh_restore = None;
        self.restore_selection = None;
        self.cancel_preview();
        self.token.cancel();
        self.generation += 1;
        self.task = Task::ready(());
        self.loading = None;
        self.directories.retain(|p, _| !p.starts_with(path));
        self.cursors.retain(|p, _| !p.starts_with(path));
        self.leaves = LeafCache::default();
        self.error = None;
        self.rebuild();
        if std::mem::take(&mut self.external_refresh_pending) {
            self.refresh(cx);
        }
        cx.notify();
    }
    fn open(&mut self, cx: &mut Context<Self>) {
        self.restore_selection = None;
        self.cancel_preview();
        let Some((entry, _, more)) = self.rows.get(self.active).cloned() else {
            return;
        };
        if more {
            self.load_directory(entry.path, DirectoryLoad::More, cx);
            return;
        }
        match entry.kind {
            Kind::Directory => self.toggle_folder(entry.path, cx),
            Kind::File => cx.emit(Open(entry.path, false, self.preview_generation)),
            _ => {
                self.error = Some("Linked or special files are not opened".into());
                cx.notify();
            }
        }
    }
    pub fn cancel_preview(&mut self) {
        self.preview_generation = self.preview_generation.wrapping_add(1);
        self.preview_task = Task::ready(());
    }
    pub(crate) fn operation_path(&self, window: &Window, cx: &App) -> Option<PathBuf> {
        if !self.focus.contains_focused(window, cx) {
            return None;
        }
        self.rows
            .get(self.active)
            .filter(|(_, _, more)| !more)
            .map(|(entry, _, _)| self.root.join(&entry.path))
    }
    pub fn is_preview_current(&self, generation: u64) -> bool {
        self.preview_enabled && self.preview_generation == generation
    }
    pub fn set_preview_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.preview_enabled = enabled;
        self.cancel_preview();
        cx.notify();
    }
    fn preview(&mut self, delayed: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.cancel_preview();
        if !self.preview_enabled {
            return;
        }
        let Some((entry, _, false)) = self.rows.get(self.active) else {
            return;
        };
        if entry.kind != Kind::File {
            return;
        }
        let path = entry.path.clone();
        let generation = self.preview_generation;
        if !delayed {
            cx.emit(Open(path, true, generation));
            return;
        }
        self.preview_task = cx.spawn_in(window, async move |this, wx| {
            wx.background_executor()
                .timer(std::time::Duration::from_millis(100))
                .await;
            let _ = this.update_in(wx, |s, window, cx| {
                if s.is_preview_current(generation) && s.focus.is_focused(window) {
                    cx.emit(Open(path, true, generation));
                }
            });
        });
    }
    fn step(&mut self, next: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.select(if next {
            (self.active + 1).min(self.rows.len().saturating_sub(1))
        } else {
            self.active.saturating_sub(1)
        });
        self.scroll.scroll_to_item(self.active, ScrollStrategy::Top);
        self.preview(true, window, cx);
        cx.notify();
    }
}
impl Render for ProjectView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.schedule_follow(window, cx);
        let selection_color = crate::ui_style::row_selection(&self.focus, window, cx);
        let row_height = crate::ui_style::tree_row_height(cx);
        v_flex()
            .size_full()
            .bg(rgb(crate::ui_theme::color(cx, 0x18191a, 0xffffff)))
            .rounded(px(10.))
            .overflow_hidden()
            .key_context("ProjectBrowser")
            .track_focus(&self.focus)
            .child(self.toolbar(cx))
            .child(div().h(px(4.)).flex_shrink_0())
            .on_action(cx.listener(|s, _: &CollapseAll, _, cx| s.collapse_all(cx)))
            .on_action(cx.listener(|s, _: &Up, w, cx| s.step(false, w, cx)))
            .on_action(cx.listener(|s, _: &Down, w, cx| s.step(true, w, cx)))
            .on_action(cx.listener(|s, _: &First, w, cx| {
                s.select(0);
                s.scroll.scroll_to_item(0, ScrollStrategy::Top);
                s.preview(true, w, cx);
                cx.notify();
            }))
            .on_action(cx.listener(|s, _: &Last, w, cx| {
                s.select(s.rows.len().saturating_sub(1));
                s.scroll.scroll_to_item(s.active, ScrollStrategy::Top);
                s.preview(true, w, cx);
                cx.notify();
            }))
            .on_action(cx.listener(|s, _: &OpenFile, _, cx| s.open(cx)))
            .on_action(cx.listener(|s, _: &Expand, w, cx| s.horizontal(true, w, cx)))
            .on_action(cx.listener(|s, _: &Collapse, w, cx| s.horizontal(false, w, cx)))
            .on_action(cx.listener(|s, _: &NewProjectItem, w, cx| s.new_popup(w, cx)))
            .on_action(cx.listener(|s, _: &CutProjectItems, _, cx| s.keyboard(Command::Cut, cx)))
            .on_action(cx.listener(|s, _: &CopyProjectItems, _, cx| s.keyboard(Command::Copy, cx)))
            .on_action(
                cx.listener(|s, _: &PasteProjectItems, _, cx| s.keyboard(Command::Paste, cx)),
            )
            .on_action(cx.listener(|s, _: &CopyProjectItemTo, _, cx| {
                s.keyboard(Command::Edit(FileAction::Copy), cx)
            }))
            .on_action(cx.listener(|s, _: &MoveProjectItemTo, _, cx| {
                s.keyboard(Command::Edit(FileAction::Move), cx)
            }))
            .on_action(cx.listener(|s, _: &RenameProjectItem, _, cx| {
                s.keyboard(Command::Edit(FileAction::Rename), cx)
            }))
            .on_action(cx.listener(|s, _: &DeleteProjectItems, _, cx| {
                s.keyboard(Command::Edit(FileAction::Delete), cx)
            }))
            .when_some(self.new_menu.as_ref(), |v, (menu, _)| {
                let scroll = self.scroll.0.borrow();
                let bounds = scroll.base_handle.bounds();
                let anchor = point(
                    bounds.origin.x + px(24.),
                    bounds.origin.y
                        + scroll.base_handle.offset().y
                        + row_height * (self.active + 1) as f32,
                );
                v.child(
                    deferred(
                        anchored()
                            .position(anchor)
                            .snap_to_window_with_margin(px(8.))
                            .child(menu.clone()),
                    )
                    .with_priority(100),
                )
            })
            .child(
                uniform_list(
                    "project-tree",
                    self.rows.len(),
                    cx.processor(move |s, range: std::ops::Range<usize>, _, cx| {
                        s.probe_visible(range.clone(), cx);
                        range
                            .map(|i| {
                                let (entry, depth, more) = s.rows[i].clone();
                                let expanded = s.directories.contains_key(&entry.path);
                                let root_row = !more && depth == 0;
                                let toggle_path = entry.path.clone();
                                let repository_path = entry.path.clone();
                                let repository_owner = cx.entity().downgrade();
                                let menu_focus = s.focus.clone();
                                let faded = s.is_cut(&entry);
                                let directory = entry.kind == Kind::Directory;
                                let path = s.root.join(&entry.path);
                                let copy_path = crate::ui_style::project_path_text(&path);
                                let relative_path = entry
                                    .path
                                    .iter()
                                    .map(|part| part.to_string_lossy())
                                    .collect::<Vec<_>>()
                                    .join("/");
                                let file_name = path
                                    .file_name()
                                    .unwrap_or_default()
                                    .to_string_lossy()
                                    .into_owned();
                                let name = if entry.path.as_os_str().is_empty() {
                                    s.root.file_name().unwrap_or_default()
                                } else {
                                    entry.path.file_name().unwrap_or_default()
                                }
                                .to_string_lossy()
                                .into_owned();
                                let name = if more {
                                    t("Load more files…").to_owned()
                                } else {
                                    name
                                };
                                h_flex()
                                    .id(("project-row", i))
                                    .relative()
                                    .w_full()
                                    .h(row_height)
                                    .pl(px(crate::ui_style::TREE_INSET
                                        + depth as f32 * crate::ui_style::TREE_INDENT))
                                    .pr(px(crate::ui_style::TREE_INSET))
                                    .gap(px(4.))
                                    .min_w_0()
                                    .when(i == s.active, |row| {
                                        row.child(crate::ui_style::tree_selection(selection_color))
                                    })
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |s, _, w, cx| {
                                            s.select(i);
                                            s.focus.focus(w, cx);
                                            cx.notify();
                                        }),
                                    )
                                    .on_click(cx.listener(move |s, e: &ClickEvent, w, cx| {
                                        s.select(i);
                                        if more
                                            || e.click_count()
                                                == if directory && s.single_click { 1 } else { 2 }
                                        {
                                            s.open(cx);
                                        } else {
                                            s.preview(false, w, cx);
                                        }
                                    }))
                                    .child(
                                        div()
                                            .id(("project-expand", i))
                                            .flex_shrink_0()
                                            .w(px(16.))
                                            .h_full()
                                            .flex()
                                            .items_center()
                                            .when(
                                                !more && directory && !s.empty(&entry.path),
                                                |d| {
                                                    d.child(
                                                        Icon::default()
                                                            .path(if expanded {
                                                                "jb/chevronDown_dark.svg"
                                                            } else {
                                                                "jb/chevronRight_dark.svg"
                                                            })
                                                            .size(px(16.)),
                                                    )
                                                    .on_mouse_down(
                                                        MouseButton::Left,
                                                        cx.listener(|s, _, window, cx| {
                                                            cx.stop_propagation();
                                                            s.focus.focus(window, cx);
                                                        }),
                                                    )
                                                    .on_click(cx.listener(
                                                        move |s, e: &ClickEvent, _, cx| {
                                                            cx.stop_propagation();
                                                            if e.click_count() == 1 {
                                                                s.toggle_folder(
                                                                    toggle_path.clone(),
                                                                    cx,
                                                                );
                                                            }
                                                        },
                                                    ))
                                                },
                                            ),
                                    )
                                    .when(!more, |row| {
                                        row.child(
                                            img(if entry.kind == Kind::Directory {
                                                crate::ui_style::themed_asset(
                                                    "jb/folder_dark_4x.svg",
                                                    cx,
                                                )
                                            } else {
                                                crate::ui_style::file_icon(&entry.path, cx)
                                            })
                                            .size(px(16.))
                                            .flex_shrink_0(),
                                        )
                                    })
                                    .child(
                                        div()
                                            .truncate()
                                            .when(faded, |d| d.opacity(0.55))
                                            .when(root_row, |d| {
                                                d.font_weight(FontWeight::SEMIBOLD).flex_shrink_0()
                                            })
                                            .child(name),
                                    )
                                    .when(root_row, |row| {
                                        row.child(
                                            div()
                                                .min_w_0()
                                                .truncate()
                                                .text_color(rgb(crate::ui_theme::color(
                                                    cx, 0x818594, 0x6c707e,
                                                )))
                                                .child(crate::ui_style::project_display_path(
                                                    &s.root,
                                                )),
                                        )
                                    })
                                    .map(|row| {
                                        if more {
                                            return row.into_any_element();
                                        }
                                        row.on_mouse_down(
                                            MouseButton::Right,
                                            cx.listener(move |s, _, w, cx| {
                                                s.cancel_preview();
                                                s.select(i);
                                                s.focus.focus(w, cx);
                                                cx.notify();
                                            }),
                                        )
                                        .context_menu(move |menu, window, cx| {
                                            // Capture the clicked path, not a row index: a filesystem
                                            // refresh may reorder the tree while this menu is open.
                                            let copy_path = copy_path.clone();
                                            let path = path.clone();
                                            let relative_path = relative_path.clone();
                                            let file_name = file_name.clone();
                                            let menu = operations::before_paths(
                                                menu.action_context(menu_focus.clone()),
                                                &repository_owner,
                                                &entry,
                                                window,
                                                cx,
                                            );
                                            let menu = menu.submenu(
                                                t("Copy Path"),
                                                window,
                                                cx,
                                                move |menu, _, _| {
                                                    let (copy_path, relative_path, file_name) = (
                                                        copy_path.clone(),
                                                        relative_path.clone(),
                                                        file_name.clone(),
                                                    );
                                                    menu.item(
                                                        PopupMenuItem::new(t("Absolute Path"))
                                                            .on_click(move |_, _, cx| {
                                                                cx.write_to_clipboard(
                                                                    ClipboardItem::new_string(
                                                                        copy_path.clone(),
                                                                    ),
                                                                );
                                                            }),
                                                    )
                                                    .item(
                                                        PopupMenuItem::new(t(
                                                            "Path From Project Root",
                                                        ))
                                                        .disabled(relative_path.is_empty())
                                                        .on_click(move |_, _, cx| {
                                                            cx.write_to_clipboard(
                                                                ClipboardItem::new_string(
                                                                    relative_path.clone(),
                                                                ),
                                                            );
                                                        }),
                                                    )
                                                    .item(
                                                        PopupMenuItem::new(t("File Name"))
                                                            .on_click(move |_, _, cx| {
                                                                cx.write_to_clipboard(
                                                                    ClipboardItem::new_string(
                                                                        file_name.clone(),
                                                                    ),
                                                                );
                                                            }),
                                                    )
                                                },
                                            );
                                            operations::after_paths(
                                                menu,
                                                &repository_owner,
                                                &entry,
                                                cx,
                                            )
                                            .item(
                                                PopupMenuItem::new(t("Show in File Manager"))
                                                    .on_click(move |_, _, cx| {
                                                        if path.parent().is_some() {
                                                            cx.reveal_path(&path);
                                                        } else {
                                                            cx.open_with_system(&path);
                                                        }
                                                    }),
                                            )
                                            .when(
                                                directory,
                                                |menu| {
                                                    let owner = repository_owner.clone();
                                                    let relative = repository_path.clone();
                                                    menu.separator().item(
                                                        PopupMenuItem::new(t("Open Repository…"))
                                                            .on_click(move |_, _, cx| {
                                                                let _ =
                                                                    owner.update(cx, |s, cx| {
                                                                        s.open_repository(
                                                                            relative.clone(),
                                                                            cx,
                                                                        );
                                                                    });
                                                            }),
                                                    )
                                                },
                                            )
                                        })
                                        .into_any_element()
                                    })
                            })
                            .collect::<Vec<_>>()
                    }),
                )
                .track_scroll(&self.scroll)
                .flex_1()
                .min_h_0(),
            )
            .when(self.loading.is_some(), |v| {
                v.child(div().px_3().child(t("Loading files…")))
            })
            .when_some(self.error.clone(), |v, error| {
                v.child(
                    v_flex()
                        .px_3()
                        .py_2()
                        .gap_1()
                        .child(
                            div()
                                .text_color(rgb(crate::ui_theme::color(cx, 0xf2a6a6, 0xc54e58)))
                                .child(if matches!(error, Notice::Io(_)) {
                                    t("Could not read project folder").to_owned()
                                } else {
                                    error.text()
                                }),
                        )
                        .when(error.retryable(), |v| {
                            v.child(
                                Button::new("retry-project-tree")
                                    .link()
                                    .small()
                                    .label(t("Refresh"))
                                    .on_click(cx.listener(|s, _, _, cx| s.refresh(cx))),
                            )
                        })
                        .when_some(error.details(), |v, details| {
                            v.child(crate::error_ui::details_button(
                                "project-tree-error",
                                details,
                            ))
                        }),
                )
            })
    }
}

#[derive(Clone, Copy)]
struct ReadingPosition {
    start: Position,
    end: Position,
    reversed: bool,
    scroll: gpui_kit::Point<Pixels>,
}

pub struct FileTab {
    pub history: bool,
    history_view: Option<Entity<crate::history_view::HistoryView>>,
    history_position: Option<crate::history_view::ReadingState>,
    jump_line: Option<usize>,
    jump_column: u32,
    pub path: PathBuf,
    pub preview: bool,
    request_focus: bool,
    root: PathBuf,
    viewer: Option<Entity<EditorState>>,
    reading_position: Option<ReadingPosition>,
    markdown: Option<Entity<crate::markdown_preview::MarkdownPreview>>,
    markdown_mode: crate::markdown_preview::Mode,
    markdown_subscription: Option<Subscription>,
    markdown_split: Option<Entity<gpui_kit::component::resizable::ResizableState>>,
    pending: Option<(Vec<u8>, crate::editing::indentation::Rules)>,
    pub documents: crate::editing::Documents,
    editing: Option<Entity<crate::editing::Editing>>,
    editing_subscriptions: Vec<Subscription>,
    changes: Option<Entity<crate::source_changes::SourceChanges>>,
    annotations_enabled: bool,
    line_history: Option<line_history::Annotation>,
    status: Notice,
    token: Cancel,
    generation: u64,
    task: Task<()>,
}
impl EventEmitter<HistoryRequested> for FileTab {}
impl EventEmitter<crate::history_view::GetRevision> for FileTab {}
impl EventEmitter<crate::markdown_preview::OpenLink> for FileTab {}
impl EventEmitter<FileSaved> for FileTab {}
impl EventEmitter<crate::source_changes::CommitChunk> for FileTab {}
impl Drop for FileTab {
    fn drop(&mut self) {
        self.token.cancel();
    }
}
impl FileTab {
    pub(crate) fn relocate(&mut self, path: PathBuf, active: bool, cx: &mut Context<Self>) {
        self.deactivate(cx);
        if file_language(&path) == file_language(&self.path) {
            self.documents
                .relocate_saved(&self.root, &self.path, &path, cx);
        } else {
            // The editor's parser belongs to the old language. Reopen the
            // saved bytes at the preserved reading position.
            self.editing_subscriptions.clear();
            self.editing = None;
            self.viewer = None;
        }
        self.path = path;
        if active {
            self.activate_with_focus(false, cx);
        }
        cx.notify();
    }
    pub(crate) fn definition_editor(&self) -> Option<Entity<EditorState>> {
        if self.history
            || (crate::markdown_preview::supported(&self.path)
                && self.markdown_mode == crate::markdown_preview::Mode::Preview)
        {
            return None;
        }
        self.viewer.clone()
    }
    pub fn root(&self) -> &std::path::Path {
        &self.root
    }
    pub fn new(root: PathBuf, path: PathBuf) -> Self {
        Self {
            root,
            path,
            history: false,
            history_view: None,
            history_position: None,
            jump_line: None,
            jump_column: 0,
            preview: false,
            request_focus: true,
            viewer: None,
            reading_position: None,
            markdown: None,
            markdown_subscription: None,
            markdown_mode: crate::markdown_preview::Mode::load(),
            markdown_split: None,
            pending: None,
            documents: Default::default(),
            editing: None,
            editing_subscriptions: Vec::new(),
            changes: None,
            annotations_enabled: false,
            line_history: None,
            status: Notice::Label(""),
            token: Cancel::default(),
            generation: 0,
            task: Task::ready(()),
        }
    }
    fn attach_document(
        &mut self,
        editing: Entity<crate::editing::Editing>,
        cx: &mut Context<Self>,
    ) {
        self.editing_subscriptions.clear();
        self.viewer = Some(editing.read(cx).editor.clone());
        if editing.read(cx).edited {
            self.preview = false;
        }
        self.editing_subscriptions
            .push(cx.observe(&editing, |s, _, cx| {
                if s.editing.as_ref().is_some_and(|d| d.read(cx).edited) {
                    s.preview = false;
                }
                s.remap_annotations(cx);
                cx.notify();
            }));
        self.editing_subscriptions.push(
            cx.subscribe(&editing, |_, _, _: &crate::editing::Saved, cx| {
                cx.emit(FileSaved)
            }),
        );
        self.changes = Some(cx.new(|cx| {
            crate::source_changes::SourceChanges::new(
                self.root.clone(),
                self.path.clone(),
                &editing,
                self.documents.clone(),
                file_language(&self.path).to_string(),
                cx,
            )
        }));
        if let Some(changes) = &self.changes {
            self.editing_subscriptions.push(cx.subscribe(
                changes,
                |_, _, event: &crate::source_changes::CommitChunk, cx| cx.emit(event.clone()),
            ));
        }
        self.markdown = None;
        self.markdown_subscription = None;
        self.sync_markdown(cx);
        self.editing_subscriptions.push(cx.subscribe(
            &editing,
            |s, editing, _: &crate::editing::Reloaded, cx| {
                if let Some(preview) = s.markdown.clone() {
                    let text = editing.read(cx).editor.read(cx).text().to_string();
                    preview.update(cx, |preview, cx| preview.refresh(&text, cx));
                }
            },
        ));
        self.editing = Some(editing);
    }
    fn has_markdown_document(&self) -> bool {
        !self.history && self.viewer.is_some() && crate::markdown_preview::supported(&self.path)
    }
    fn sync_markdown(&mut self, cx: &mut Context<Self>) {
        if !self.has_markdown_document()
            || self.markdown_mode == crate::markdown_preview::Mode::Source
        {
            self.markdown_subscription = None;
            self.markdown = None;
            return;
        }
        if self.markdown.is_some() {
            return;
        }
        let editor = self.viewer.as_ref().unwrap().clone();
        let path = self.root.join(&self.path);
        let preview = cx.new(|cx| crate::markdown_preview::MarkdownPreview::new(&editor, path, cx));
        self.markdown_subscription = Some(cx.subscribe(
            &preview,
            |s, _, event: &crate::markdown_preview::OpenLink, cx| {
                if let Ok(path) = event.0.strip_prefix(&s.root) {
                    cx.emit(crate::markdown_preview::OpenLink(path.to_path_buf()));
                }
            },
        ));
        self.markdown = Some(preview);
        self.markdown_split.get_or_insert_with(|| {
            cx.new(|_| gpui_kit::component::resizable::ResizableState::default())
        });
    }
    pub fn file_toolbar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.history {
            return None;
        }
        let markdown = self.has_markdown_document();
        let reload = Button::new(if markdown {
            "markdown-reload"
        } else {
            "reload-file"
        })
        .ghost()
        .small()
        .icon(Icon::default().path("jb/refresh_dark.svg").size(px(16.)))
        .tooltip(t("Reload file"))
        .on_click(cx.listener(|s, _, window, cx| s.reload(window, cx)));
        if !markdown {
            return Some(reload.into_any_element());
        }
        Some(
            h_flex()
                .gap_1()
                .children(
                    crate::markdown_preview::Mode::ALL
                        .into_iter()
                        .enumerate()
                        .map(|(i, mode)| {
                            Button::new(("markdown-mode", i))
                                .ghost()
                                .small()
                                .icon(Icon::default().path(mode.icon()).size(px(16.)))
                                .selected(self.markdown_mode == mode)
                                .tooltip(t(mode.label()))
                                .on_click(cx.listener(move |s, _, window, cx| {
                                    s.markdown_mode = mode;
                                    if mode == crate::markdown_preview::Mode::Preview {
                                        s.line_history = None;
                                    }
                                    s.sync_markdown(cx);
                                    mode.save();
                                    if mode == crate::markdown_preview::Mode::Preview {
                                        if let Some(preview) = &s.markdown {
                                            preview.read(cx).focus_handle(cx).focus(window, cx);
                                        }
                                    } else if let Some(editor) = &s.viewer {
                                        editor.update(cx, |state, cx| state.focus(window, cx));
                                    }
                                    cx.notify();
                                }))
                        }),
                )
                .child(reload)
                .into_any_element(),
        )
    }
    pub fn dirty(&self, cx: &App) -> bool {
        self.editing
            .as_ref()
            .is_some_and(|d| d.read(cx).pending(cx))
    }
    pub fn save(&mut self, cx: &mut Context<Self>) {
        if let Some(d) = &self.editing {
            d.update(cx, |d, cx| d.save(cx));
        }
    }
    pub fn history(root: PathBuf, path: PathBuf) -> Self {
        let mut tab = Self::new(root, path);
        tab.history = true;
        tab
    }
    pub fn history_source_request(&self, cx: &App) -> Option<crate::history_view::SourceRequest> {
        self.history_view.as_ref()?.read(cx).source_request(cx)
    }
    pub fn show_revision(&self, hash: &str, cx: &mut Context<Self>) {
        if let Some(view) = &self.history_view {
            view.update(cx, |s, cx| s.show_revision(hash, cx));
        }
    }
    pub fn open_search_hit(&mut self, line: usize, cx: &mut Context<Self>) {
        // Reveal the source for this tab only. Preserve the saved Markdown layout.
        if self.markdown_mode == crate::markdown_preview::Mode::Preview
            && crate::markdown_preview::supported(&self.path)
        {
            self.markdown_mode = crate::markdown_preview::Mode::Split;
            self.request_focus = true;
        }
        self.jump_to_line(line, cx);
    }
    pub fn jump_to_line(&mut self, line: usize, cx: &mut Context<Self>) {
        self.jump_to_position(Position::new(line as u32, 0), cx);
    }
    pub fn jump_to_position(&mut self, position: Position, cx: &mut Context<Self>) {
        self.jump_line = Some(position.line as usize);
        self.jump_column = position.character;
        self.reading_position = None;
        cx.notify();
    }
    pub fn navigation_position(&self, cx: &App) -> Position {
        if let Some(line) = self.jump_line {
            return Position::new(line as u32, self.jump_column);
        }
        if let Some(viewer) = &self.viewer {
            return viewer.read(cx).cursor_position();
        }
        self.reading_position
            .map(|p| if p.reversed { p.start } else { p.end })
            .unwrap_or(Position::new(0, 0))
    }
    fn history_requested(&mut self, selected: bool, cx: &mut Context<Self>) {
        if self.history {
            return;
        }
        let selection = if selected {
            let Some(viewer) = &self.viewer else {
                return;
            };
            let state = viewer.read(cx);
            let range = state.selected_range();
            let start = state.text().offset_to_position(range.start).line as usize;
            let end = state.text().offset_to_position(range.end).line as usize;
            Some(plico::file_history::Selection {
                text: state.text().to_string(),
                lines: start..end + 1,
            })
        } else {
            None
        };
        cx.emit(HistoryRequested {
            revision: None,
            path: self.path.clone(),
            selection,
        });
    }
    fn discard_reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(document) = &self.editing {
            document.update(cx, |d, cx| d.reload(window, cx));
        } else {
            self.activate(cx);
        }
    }
    fn reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.editing.as_ref().is_some_and(|d| d.read(cx).saving()) {
            return;
        }
        if !self.dirty(cx) {
            self.discard_reload(window, cx);
            return;
        }
        let owner = cx.entity().downgrade();
        window.open_dialog(cx, move |dialog, _, _| {
            dialog
                .title(t("Reload from Disk"))
                .child(t(
                    "Discard your unsaved changes and reload this file from disk?",
                ))
                .on_ok({
                    let owner = owner.clone();
                    move |_, window, cx| {
                        let _ = owner.update(cx, |s, cx| s.discard_reload(window, cx));
                        true
                    }
                })
                .footer(
                    gpui_kit::component::h_flex()
                        .justify_end()
                        .gap_2()
                        .child(
                            gpui_kit::component::dialog::DialogAction::new().child(
                                Button::new("reload-confirm")
                                    .primary()
                                    .label(t("Reload file")),
                            ),
                        )
                        .child(
                            gpui_kit::component::dialog::DialogClose::new()
                                .trigger(|b| b.label(t("Cancel"))),
                        ),
                )
        });
    }
    pub fn escape(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .changes
            .as_ref()
            .is_some_and(|changes| changes.update(cx, |s, cx| s.dismiss(cx)))
        {
            return;
        }
        if let Some(viewer) = &self.viewer {
            if viewer.read(cx).focus_handle(cx).is_focused(window) {
                viewer.update(cx, |state, cx| state.unselect(window, cx));
            }
        }
    }
    pub fn deactivate(&mut self, cx: &mut Context<Self>) {
        self.line_history = None;
        self.changes = None;
        // Retaining editor undo history must not retain an invisible preview's
        // parser and document subscription. attach_document rebuilds it on return.
        self.markdown_subscription = None;
        self.markdown = None;
        if let Some(view) = &self.history_view {
            self.history_position = Some(view.read(cx).reading_state());
        }
        if let Some(viewer) = &self.viewer {
            let state = viewer.read(cx);
            let range = state.selected_range();
            self.reading_position = Some(ReadingPosition {
                start: state.text().offset_to_position(range.start),
                end: state.text().offset_to_position(range.end),
                reversed: state.cursor() == range.start && !range.is_empty(),
                scroll: state.scroll_offset(),
            });
        }
        self.token.cancel();
        self.generation += 1;
        self.task = Task::ready(());
        self.save(cx);
        if !self
            .editing
            .as_ref()
            .is_some_and(|d| d.read(cx).edited || d.read(cx).pending(cx))
        {
            self.viewer = None;
            self.editing = None;
            self.editing_subscriptions.clear();
        }
        self.pending = None;
        self.history_view = None;
        cx.notify();
    }
    pub fn activate(&mut self, cx: &mut Context<Self>) {
        self.activate_with_focus(true, cx);
    }
    pub fn focus_viewer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.request_focus = self.viewer.is_none();
        if self.markdown_mode == crate::markdown_preview::Mode::Preview {
            if let Some(preview) = &self.markdown {
                preview.read(cx).focus_handle(cx).focus(window, cx);
                return;
            }
        }
        if let Some(viewer) = &self.viewer {
            viewer.update(cx, |state, cx| state.focus(window, cx));
        }
    }
    pub fn activate_with_focus(&mut self, request_focus: bool, cx: &mut Context<Self>) {
        self.request_focus = request_focus;
        self.deactivate(cx);
        if self.history {
            self.history_view = Some(cx.new(|cx| {
                crate::history_view::HistoryView::new(
                    plico::git::Repository::new(self.root.clone()),
                    self.path.clone(),
                    None,
                    self.history_position.clone(),
                    cx,
                )
            }));
            if let Some(view) = &self.history_view {
                cx.subscribe(
                    view,
                    |_, _, event: &crate::history_view::GetRevision, cx| cx.emit(event.clone()),
                )
                .detach();
            }
            self.status = Notice::Label("");
            return;
        }
        if let Some(editing) = self
            .editing
            .clone()
            .or_else(|| self.documents.get(&self.root, &self.path))
        {
            self.attach_document(editing, cx);
            self.status = Notice::Label("");
            cx.notify();
            return;
        }
        self.token = Cancel::default();
        self.status = "Loading file…".into();
        let token = self.token.clone();
        let root = self.root.clone();
        let path = self.path.clone();
        let generation = self.generation;
        self.task = cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    Project::new(&root)?.read_bytes(&path, &token).map(|bytes| {
                        (
                            bytes,
                            crate::editing::indentation::Rules::read(&root, &path),
                        )
                    })
                })
                .await;
            let _ = this.update(cx, |s, cx| {
                if generation != s.generation {
                    return;
                }
                match result {
                    Ok(bytes) => {
                        s.pending = Some(bytes);
                        s.status = Notice::Label("");
                    }
                    Err(e) => s.status = error_text(e),
                }
                cx.notify();
            });
        });
        cx.notify();
    }
}
impl Render for FileTab {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some((bytes, rules)) = self.pending.take() {
            match plico::file_document::Document::new(bytes) {
                Err(error) => {
                    self.status = match error {
                        plico::file_document::Error::Binary => {
                            "Binary file cannot be displayed as text".into()
                        }
                        _ => "File encoding is not supported".into(),
                    };
                }
                Ok(document) => {
                    let position = self.reading_position;
                    let language = file_language(&self.path);
                    let editing = self.documents.get_or_create(
                        self.root.clone(),
                        self.path.clone(),
                        document,
                        |text, cx| {
                            cx.new(|cx| {
                                let indent = rules.resolve(text, language);
                                let mut state = EditorState::new(window, cx)
                                    .tab_size(indent.step)
                                    .with_display_tab_width(indent.width)
                                    .default_value(text.to_owned())
                                    .line_number(true)
                                    .language(language);
                                state.set_readonly(false, cx);
                                if let Some(position) = position {
                                    let start = state.text().position_to_offset(&position.start);
                                    let end = state.text().position_to_offset(&position.end);
                                    state.set_selected_range_with_direction(
                                        start..end,
                                        position.reversed,
                                        cx,
                                    );
                                    state.set_scroll_offset(position.scroll, cx);
                                }
                                state
                            })
                        },
                        cx,
                    );
                    let viewer = editing.read(cx).editor.clone();
                    self.attach_document(editing, cx);
                    self.viewer = Some(viewer);
                }
            }
        }
        if self.history {
            if self.request_focus {
                if let Some(history) = &self.history_view {
                    history.read(cx).focus_handle(cx).focus(window, cx);
                }
                self.request_focus = false;
            }
            return div()
                .size_full()
                .key_context("ProjectFileTab")
                .children(self.history_view.clone())
                .into_any_element();
        }
        // Keep the requested line until asynchronous file loading creates the editor.
        if let Some(viewer) = self.viewer.as_ref() {
            if self.request_focus {
                if self.markdown_mode == crate::markdown_preview::Mode::Preview
                    && self.markdown.is_some()
                {
                    self.markdown
                        .as_ref()
                        .unwrap()
                        .read(cx)
                        .focus_handle(cx)
                        .focus(window, cx);
                } else {
                    viewer.update(cx, |state, cx| state.focus(window, cx));
                }
                self.request_focus = false;
            }
            if let Some(line) = self.jump_line.take() {
                let column = self.jump_column;
                viewer.update(cx, |s, cx| {
                    s.set_cursor_position(Position::new(line as u32, column), window, cx)
                });
            }
        }
        if self.annotations_enabled
            && self.line_history.is_none()
            && self.viewer.is_some()
            && !(self.markdown.is_some()
                && self.markdown_mode == crate::markdown_preview::Mode::Preview)
        {
            self.start_annotations(window, cx);
        }
        v_flex()
            .key_context("ProjectFileTab")
            .size_full()
            .bg(rgb(crate::ui_theme::color(cx, 0x18191a, 0xffffff)))
            .on_action(cx.listener(|s, _: &SaveFile, _, cx| s.save(cx)))
            .on_action(cx.listener(|s, _: &ToggleLineHistory, w, cx| s.toggle_line_history(w, cx)))
            .on_action(cx.listener(|s, _: &ShowFileHistory, _, cx| s.history_requested(false, cx)))
            .on_action(
                cx.listener(|s, _: &ShowSelectionHistory, _, cx| s.history_requested(true, cx)),
            )
            .children(
                self.editing
                    .as_ref()
                    .and_then(|d| crate::editing::Editing::error_banner(d, &self.documents, cx)),
            )
            .when_some(self.viewer.clone(), |v, viewer| {
                let checked = self.line_history.is_some();
                let width = self.annotation_width(cx);
                let editor = viewer.clone();
                let source = div()
                    .ml(width)
                    .id("source-file-editor")
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(
                        Editor::new(&viewer)
                            .context_menu(|_, _, _| {
                                gpui_kit::component::native_menu::NativeMenu::new()
                            })
                            .readonly(self.documents.locked())
                            .appearance(false)
                            .bordered(false)
                            .h_full()
                            .font_family(crate::ui_font::editor_family(cx))
                            .text_size(crate::ui_font::editor_size(cx)),
                    )
                    .children(self.changes.clone())
                    .context_menu(move |menu, window, cx| {
                        let state = editor.read(cx);
                        if state
                            .source_gutter_right()
                            .is_some_and(|right| window.mouse_position().x <= right)
                        {
                            let (wrap, numbers) = state.source_layout();
                            let viewer = editor.clone();
                            return menu
                                .menu_with_check(
                                    t("Annotate with Git Blame"),
                                    checked,
                                    Box::new(ToggleLineHistory),
                                )
                                .separator()
                                .item(PopupMenuItem::new(t("Soft-Wrap")).checked(wrap).on_click(
                                    move |_, _, cx| {
                                        viewer.update(cx, |e, cx| {
                                            e.restore_source_layout((!wrap, numbers), cx)
                                        });
                                    },
                                ));
                        }
                        menu.menu(t("Cut"), Box::new(gpui_kit::base::input::Cut))
                            .menu(t("Copy"), Box::new(gpui_kit::base::input::Copy))
                            .menu(t("Paste"), Box::new(gpui_kit::base::input::Paste))
                            .menu(t("Select All"), Box::new(gpui_kit::base::input::SelectAll))
                            .separator()
                            .menu(t("Show History"), Box::new(ShowFileHistory))
                            .menu(
                                t("Show History for Selection…"),
                                Box::new(ShowSelectionHistory),
                            )
                    });
                let source = div()
                    .relative()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .size_full()
                    .child(source)
                    .children(self.annotation_gutter(&viewer, width, cx));
                use crate::markdown_preview::Mode;
                match (&self.markdown, self.markdown_mode) {
                    (Some(preview), Mode::Preview) => {
                        v.child(div().flex_1().min_h_0().child(preview.clone()))
                    }
                    (Some(preview), Mode::Split) => v.child(
                        gpui_kit::component::resizable::h_resizable((
                            "markdown-split",
                            cx.entity_id(),
                        ))
                        .with_state(self.markdown_split.as_ref().unwrap())
                        .child(gpui_kit::component::resizable::resizable_panel().child(source))
                        .child(
                            gpui_kit::component::resizable::resizable_panel()
                                .child(preview.clone()),
                        ),
                    ),
                    _ => v.child(source),
                }
            })
            .when(!matches!(self.status, Notice::Label("")), |v| {
                v.child(
                    v_flex()
                        .flex_1()
                        .min_h_0()
                        .items_center()
                        .justify_center()
                        .gap_3()
                        .px_4()
                        .child(div().text_center().child(self.status.text()))
                        .when(self.status.retryable(), |v| {
                            v.child(
                                Button::new("retry-project-file")
                                    .link()
                                    .label(t("Reload file"))
                                    .on_click(cx.listener(|s, _, _, cx| s.activate(cx))),
                            )
                        })
                        .when_some(self.status.details(), |v, details| {
                            v.child(crate::error_ui::details_button(
                                "project-file-error",
                                details,
                            ))
                        }),
                )
            })
            .into_any_element()
    }
}
fn directory_error_text(error: project_files::Error) -> Notice {
    match error {
        project_files::Error::ChangedDuringRead => {
            "Folder changed. Refresh to reload its files.".into()
        }
        error => error_text(error),
    }
}
fn error_text(error: project_files::Error) -> Notice {
    use project_files::Error::*;
    match error {
        Cancelled => "Cancelled".into(),
        InvalidPath => "Invalid project path".into(),
        LinkedPath => "Linked or special files are not opened".into(),
        NotDirectory => "Folder is no longer available".into(),
        NotFile => "Not a regular file".into(),
        DirectoryTooLarge => "Folder exceeds the display limit".into(),
        FileTooLarge => "File exceeds the 5 MiB preview limit".into(),
        ChangedDuringRead => "File changed while reading; reload it".into(),
        Io(e) => Notice::Io(e.to_string()),
    }
}

#[derive(Clone)]
enum Notice {
    Label(&'static str),
    Io(String),
}
impl From<&'static str> for Notice {
    fn from(label: &'static str) -> Self {
        Self::Label(label)
    }
}
impl Notice {
    fn details(&self) -> Option<String> {
        if let Self::Io(error) = self {
            Some(error.clone())
        } else {
            None
        }
    }
    fn retryable(&self) -> bool {
        matches!(
            self,
            Self::Io(_)
                | Self::Label(
                    "File changed while reading; reload it"
                        | "Folder changed. Refresh to reload its files."
                        | "Folder is no longer available"
                        | "Not a regular file"
                )
        )
    }
    fn text(&self) -> String {
        match self {
            Self::Label(label) => t(label).to_owned(),
            Self::Io(_) => t("Could not read project file").to_owned(),
        }
    }
}

pub(crate) fn file_language(path: &Path) -> &'static str {
    use gpui_kit::component::{diff::detected_language, highlighter::Language};

    // Editor-backed views must select the same grammar as the read-only Diff.
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    match Language::from_str(&detected_language(&name)) {
        Language::Plain => match path.extension().and_then(|ext| ext.to_str()) {
            Some(ext) if ext.eq_ignore_ascii_case("xml") || ext.eq_ignore_ascii_case("svg") => {
                "xml"
            }
            _ => "plaintext",
        },
        language => language.name(),
    }
}

#[cfg(all(test, feature = "desktop-tests"))]
mod language_tests {
    use super::{Path, file_language};
    use gpui_kit::component::{
        Rope,
        diff::DiffFile,
        highlighter::{HighlightTheme, SyntaxHighlighter},
    };

    #[test]
    fn editor_and_diff_share_filename_rules() {
        for (path, expected) in [
            ("src/plugin/Greeter.KT", "kotlin"),
            ("scripts/run.kts", "kotlin"),
            ("build.gradle.kts", "kotlin"),
            ("types.pyi", "python"),
            ("app.jsx", "javascript"),
            ("view.tsx", "tsx"),
            ("types.mts", "typescript"),
            ("config.jsonc", "json"),
            ("README.markdown", "markdown"),
            ("pipeline.yml", "yaml"),
            ("lib.hpp", "cpp"),
        ] {
            assert_eq!(file_language(Path::new(path)), expected, "{path}");
            assert_eq!(
                DiffFile::added(path, "").language().as_str(),
                expected,
                "{path}"
            );
        }
        assert_eq!(file_language(Path::new("icon.SVG")), "xml");
        assert_eq!(file_language(Path::new("dir.kt/README")), "plaintext");
        assert_eq!(file_language(Path::new("notes.unknown")), "plaintext");
    }

    #[test]
    fn keywords_and_strings_have_foreground_colors_without_diff_decorations() {
        let theme = HighlightTheme::default_dark();
        for (path, code, keyword) in [
            ("Greeter.kt", "fun greet() = \"hello\"", "fun"),
            ("build.gradle.kts", "val name = \"hello\"", "val"),
            ("App.cs", "class App { string name = \"hello\"; }", "class"),
            ("query.sql", "SELECT 'hello';", "SELECT"),
            ("app.rb", "def greet\n  \"hello\"\nend", "def"),
            (
                "app.php",
                "<?php function greet() { return 'hello'; }",
                "function",
            ),
            ("app.lua", "local name = 'hello'", "local"),
            ("App.swift", "func greet() { print(\"hello\") }", "func"),
            ("App.scala", "object App { def greet = \"hello\" }", "def"),
            ("App.tsx", "const view = <div title=\"hello\" />;", "const"),
        ] {
            let language = file_language(Path::new(path));
            let mut highlighter = SyntaxHighlighter::new(language);
            assert!(highlighter.update(None, &Rope::from_str(code), None));
            let styles = highlighter.styles(&(0..code.len()), theme.as_ref());
            for (token, kind) in [(keyword, "keyword"), ("hello", "string")] {
                let offset = code.find(token).unwrap();
                let expected = theme.style.syntax.style(kind).unwrap().color.unwrap();
                assert!(
                    styles.iter().any(|(range, style)| {
                        range.contains(&offset) && style.color == Some(expected)
                    }),
                    "{path} missing {kind} foreground for {token}"
                );
            }
        }
    }
}

#[cfg(all(test, feature = "desktop-tests"))]
mod source_navigation_tests {
    extern crate gpui_kit as gpui;
    use super::FileTab;
    use gpui::AppContext as _;
    use std::path::PathBuf;
    #[gpui::test]
    fn file_toolbar_excludes_history_and_annotations_keep_source_origin(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(gpui::component::init);
        let mut source = None;
        let (_, cx) = cx.add_window_view(|w, cx| {
            let path = PathBuf::from("示例 file.rs");
            let history = cx.new(|_| FileTab::history(PathBuf::new(), path.clone()));
            assert!(history.update(cx, |s, cx| s.file_toolbar(cx)).is_none());
            let tab = cx.new(|_| {
                let mut file = FileTab::new(PathBuf::new(), path);
                file.pending = Some((b"fn sample() {}\n".to_vec(), Default::default()));
                file
            });
            source = Some(tab.clone());
            gpui::component::Root::new(tab, w, cx)
        });
        let source = source.unwrap();
        let mut positions = Vec::new();
        for enabled in [false, true, false] {
            cx.update(|w, cx| {
                source.update(cx, |s, cx| {
                    assert!(s.file_toolbar(cx).is_some());
                    if enabled != s.annotations_enabled {
                        s.toggle_line_history(w, cx);
                    }
                });
                let _ = w.draw(cx);
                let viewer = source.read(cx).viewer.as_ref().unwrap().read(cx);
                positions.push(viewer.visible_source_line_extents()[0].1);
            });
        }
        assert_eq!(positions, [positions[0]; 3]);
    }
    #[gpui::test]
    fn hidden_markdown_releases_preview_but_retains_edited_document(cx: &mut gpui::TestAppContext) {
        cx.update(gpui::component::init);
        let mut handles = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let root = std::env::temp_dir().join("plico-preview-lifecycle");
            let path = PathBuf::from("README.md");
            let documents = crate::editing::Documents::default();
            let editing = documents.get_or_create(
                root.clone(),
                path.clone(),
                plico::file_document::Document::new(b"# Saved draft".to_vec()).unwrap(),
                |text, cx| {
                    cx.new(|cx| {
                        gpui::component::input::EditorState::new(window, cx)
                            .default_value(text.to_owned())
                    })
                },
                cx,
            );
            // An edited, successfully saved document still retains its undo history.
            editing.update(cx, |s, _| s.edited = true);
            let tab = cx.new(|cx| {
                let mut tab = FileTab::new(root, path);
                tab.documents = documents;
                tab.markdown_mode = crate::markdown_preview::Mode::Split;
                tab.attach_document(editing.clone(), cx);
                tab
            });
            handles = Some((tab.clone(), editing));
            gpui::component::Root::new(tab, window, cx)
        });
        let (tab, editing) = handles.unwrap();
        let preview = cx.update(|_, cx| {
            tab.update(cx, |s, cx| {
                let preview = s.markdown.as_ref().unwrap().downgrade();
                let editor_id = s.viewer.as_ref().unwrap().entity_id();
                s.deactivate(cx);
                assert!(
                    s.markdown.is_none(),
                    "hidden preview must not retain parsing state"
                );
                assert_eq!(s.viewer.as_ref().unwrap().entity_id(), editor_id);
                assert_eq!(s.editing.as_ref().unwrap().entity_id(), editing.entity_id());
                preview
            })
        });
        cx.update(|_, _| {});
        assert!(preview.upgrade().is_none());
        cx.update(|_, cx| {
            tab.update(cx, |s, cx| {
                s.activate(cx);
                assert!(s.markdown.is_some());
                assert_eq!(s.editing.as_ref().unwrap().entity_id(), editing.entity_id());
                assert_eq!(
                    s.viewer.as_ref().unwrap().read(cx).text().to_string(),
                    "# Saved draft"
                );
            })
        });
    }
    #[gpui::test]
    fn source_markdown_does_not_create_preview(cx: &mut gpui::TestAppContext) {
        cx.update(gpui::component::init);
        let mut handles = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let root = std::env::temp_dir().join("plico-preview-lifecycle");
            let path = PathBuf::from("README.md");
            let documents = crate::editing::Documents::default();
            let editing = documents.get_or_create(
                root.clone(),
                path.clone(),
                plico::file_document::Document::new(b"# Saved draft".to_vec()).unwrap(),
                |text, cx| {
                    cx.new(|cx| {
                        gpui::component::input::EditorState::new(window, cx)
                            .default_value(text.to_owned())
                    })
                },
                cx,
            );
            // An edited, successfully saved document still retains its undo history.
            editing.update(cx, |s, _| s.edited = true);
            let tab = cx.new(|cx| {
                let mut tab = FileTab::new(root, path);
                tab.documents = documents;
                tab.markdown_mode = crate::markdown_preview::Mode::Source;
                tab.attach_document(editing.clone(), cx);
                tab
            });
            handles = Some((tab.clone(), editing));
            gpui::component::Root::new(tab, window, cx)
        });
        let (tab, editing) = handles.unwrap();
        cx.update(|_, cx| {
            tab.update(cx, |s, cx| {
                assert!(
                    s.markdown.is_none(),
                    "source mode must not create a preview"
                );
                assert!(
                    s.file_toolbar(cx).is_some(),
                    "mode controls must remain available"
                );
                assert_eq!(s.editing.as_ref().unwrap().entity_id(), editing.entity_id());
            });
        });
        let released = cx.update(|_, cx| {
            tab.update(cx, |s, cx| {
                s.markdown_mode = crate::markdown_preview::Mode::Split;
                s.sync_markdown(cx);
                let preview = s.markdown.as_ref().unwrap().downgrade();
                let split = s.markdown_split.as_ref().unwrap().entity_id();
                s.markdown_mode = crate::markdown_preview::Mode::Source;
                s.sync_markdown(cx);
                assert!(s.markdown.is_none());
                assert!(s.markdown_subscription.is_none());
                assert!(s.file_toolbar(cx).is_some());
                assert_eq!(s.markdown_split.as_ref().unwrap().entity_id(), split);
                preview
            })
        });
        cx.update(|_, _| {});
        assert!(released.upgrade().is_none());
        cx.update(|window, cx| {
            tab.update(cx, |s, cx| {
                let editor = s.viewer.as_ref().unwrap().clone();
                editor.update(cx, |state, cx| {
                    state.set_value("# Updated source", window, cx)
                });
                s.markdown_mode = crate::markdown_preview::Mode::Preview;
                s.sync_markdown(cx);
                assert!(s.markdown.is_some());
                assert_eq!(s.viewer.as_ref().unwrap().entity_id(), editor.entity_id());
                assert_eq!(s.editing.as_ref().unwrap().entity_id(), editing.entity_id());
                assert_eq!(editor.read(cx).text().to_string(), "# Updated source");
            });
        });
    }
    #[gpui::test]
    fn source_jump_waits_for_the_editor_to_load(cx: &mut gpui::TestAppContext) {
        cx.update(gpui::component::init);
        let mut tab = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| {
                let mut tab = FileTab::new(PathBuf::new(), PathBuf::from("source.txt"));
                tab.jump_to_line(2, cx);
                tab
            });
            tab = Some(view.clone());
            gpui::component::Root::new(view, window, cx)
        });
        let tab = tab.unwrap();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        tab.read_with(cx, |tab, _| {
            assert_eq!(
                tab.jump_line,
                Some(2),
                "loading must not consume the requested line"
            )
        });
        cx.update(|_, cx| {
            tab.update(cx, |tab, cx| {
                tab.pending = Some(("first\nsecond\nselected\nlast\n".into(), Default::default()));
                cx.notify();
            })
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        tab.read_with(cx, |tab, cx| {
            assert!(tab.jump_line.is_none());
            assert_eq!(tab.viewer.as_ref().unwrap().read(cx).cursor(), 13);
        });
    }
}

#[cfg(all(test, feature = "desktop-tests"))]
mod context_menu_tests {
    extern crate gpui_kit as gpui;
    use super::*;
    use core::prelude::v1::test;

    #[gpui::test]
    fn copy_uses_right_clicked_path_even_when_refresh_reorders_rows(cx: &mut gpui::TestAppContext) {
        cx.update(gpui::component::init);
        let mut project = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| ProjectView::new(PathBuf::from("/repo"), cx));
            view.update(cx, |s, _| {
                s.task = Task::ready(());
                s.loading = None;
                s.directories.insert(
                    PathBuf::new(),
                    vec![
                        Entry {
                            path: "first.txt".into(),
                            kind: Kind::File,
                        },
                        Entry {
                            path: "中文 folder".into(),
                            kind: Kind::Directory,
                        },
                    ],
                );
                s.rebuild();
            });
            project = Some(view.clone());
            gpui::component::Root::new(view, window, cx)
        });
        cx.update(|w, cx| w.draw(cx).clear(cx));
        // Third row, centered at the test window's actual font scale.
        let press = cx.update(|_, cx| {
            point(
                px(100.),
                px(44.) + crate::ui_style::tree_row_height(cx) * 2.5,
            )
        });
        cx.simulate_mouse_down(press, MouseButton::Right, Default::default());
        cx.simulate_mouse_up(press, MouseButton::Right, Default::default());
        cx.run_until_parked();
        cx.update(|w, cx| {
            project.as_ref().unwrap().update(cx, |s, cx| {
                assert_eq!(s.rows[s.active].0.path, Path::new("中文 folder"));
                s.rows.swap(1, 2);
                cx.notify();
            });
            w.draw(cx).clear(cx);
        });
        // New, Cut, Copy, Copy Path → Absolute Path.
        cx.simulate_keystrokes("down down down down right enter");
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(
                cx.read_from_clipboard().unwrap().text().unwrap(),
                crate::ui_style::project_path_text(
                    &std::path::absolute("/repo").unwrap().join("中文 folder")
                )
            )
        });
    }
}
