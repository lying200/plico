use super::*;
use exclusions::Entry;
use std::{collections::HashSet, sync::Arc};

#[derive(Clone, Copy, PartialEq)]
enum Mark {
    None,
    Partial,
    Full,
}

pub(super) struct Tree {
    pub(super) started: bool,
    pub(super) files: bool,
    pub(super) included: bool,
    pub(super) message: Option<String>,
    pub(super) count: Option<Result<(usize, usize, bool), String>>,
    nodes: Arc<Vec<Entry>>,
    expanded: HashSet<PathBuf>,
    visible: Vec<(usize, Mark)>,
    selection: HashSet<PathBuf>,
    cursor: Option<PathBuf>,
    anchor: Option<PathBuf>,
    focus: FocusHandle,
    scroll: UniformListScrollHandle,
    loading: Option<PathBuf>,
    token: Cancel,
    preview_token: Cancel,
    pub(super) count_token: Cancel,
    task: Task<()>,
    preview: Task<()>,
    counting: Task<()>,
}

impl Drop for Tree {
    fn drop(&mut self) {
        self.stop();
    }
}

impl Tree {
    pub(super) fn stop(&self) {
        self.token.cancel();
        self.preview_token.cancel();
        self.count_token.cancel();
    }
    #[cfg(all(test, feature = "desktop-tests"))]
    pub(super) fn choose(&mut self, path: &str, toggle: bool, extend: bool) {
        let i = self
            .visible
            .iter()
            .position(|(idx, _)| self.nodes[*idx].path == std::path::Path::new(path))
            .unwrap();
        self.select(i, toggle, extend);
    }
    pub(super) fn new(cx: &mut Context<Editor>) -> Self {
        Self {
            started: false,
            files: true,
            included: false,
            count: None,
            message: None,
            nodes: Arc::new(vec![Entry {
                path: PathBuf::new(),
                dir: true,
            }]),
            expanded: HashSet::new(),
            visible: vec![(0, Mark::None)],
            selection: HashSet::new(),
            cursor: None,
            anchor: None,
            focus: cx.focus_handle(),
            scroll: UniformListScrollHandle::new(),
            loading: None,
            token: Cancel::default(),
            preview_token: Cancel::default(),
            count_token: Cancel::default(),
            task: Task::ready(()),
            preview: Task::ready(()),
            counting: Task::ready(()),
        }
    }

    pub(super) fn clear_selection(&mut self) {
        self.selection.clear();
        self.cursor = None;
        self.anchor = None;
    }

    pub(super) fn enabled(&self, recursive: bool) -> bool {
        self.visible.iter().any(|(idx, _)| {
            let node = &self.nodes[*idx];
            self.selection.contains(&node.path) && (!recursive || node.dir)
        })
    }

    pub(super) fn loading(&self) -> bool {
        self.loading.is_some()
    }

    fn select(&mut self, index: usize, toggle: bool, extend: bool) {
        let Some((key, _)) = self.visible.get(index) else {
            return;
        };
        let path = self.nodes[*key].path.clone();
        self.cursor = Some(path.clone());
        if !toggle {
            self.selection.clear();
        }
        if extend {
            let anchor = self
                .visible
                .iter()
                .position(|(i, _)| self.anchor.as_ref() == Some(&self.nodes[*i].path))
                .unwrap_or(index);
            for (i, _) in &self.visible[anchor.min(index)..=anchor.max(index)] {
                self.selection.insert(self.nodes[*i].path.clone());
            }
        } else {
            self.anchor = Some(path.clone());
            if !toggle || !self.selection.remove(&path) {
                self.selection.insert(path);
            }
        }
    }
}

impl Editor {
    // Count names independently of expansion. Tree navigation and filters never restart the scan.
    pub(super) fn recount(&mut self, cx: &mut Context<Self>) {
        self.tree.count_token.cancel();
        self.tree.counting = Task::ready(());
        self.tree.count = None;
        let Some(i) = self.current else { return };
        self.tree.count_token = Cancel::default();
        let token = self.tree.count_token.clone();
        let root = self.root.clone();
        let text = self.draft.items[i].pattern.clone();
        self.tree.counting = cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(200))
                .await;
            if token.cancelled() {
                return;
            }
            let worker = token.clone();
            let result = cx
                .background_spawn(async move {
                    let pattern = Pattern::parse(&root, &text)?;
                    exclusions::count(&root, &pattern, &worker)
                })
                .await;
            let _ = this.update(cx, |s, cx| {
                if !token.cancelled() {
                    s.tree.count = Some(result);
                    cx.notify();
                }
            });
        });
    }
    // Only explicitly expanded directories are retained. Closing a branch releases its descendants.
    pub(super) fn toggle_dir(&mut self, dir: PathBuf, cx: &mut Context<Self>) {
        let tree = &mut self.tree;
        tree.started = true;
        self.error = None;
        tree.token.cancel();
        tree.task = Task::ready(());
        let loading_same = tree.loading.take().as_ref() == Some(&dir);
        if tree.expanded.remove(&dir) || loading_same {
            let keep = |p: &PathBuf| p == &dir || !p.starts_with(&dir);
            Arc::make_mut(&mut tree.nodes).retain(|n| keep(&n.path));
            tree.expanded.retain(keep);
            tree.selection.retain(keep);
            tree.visible.clear();
            self.preview(cx);
            cx.notify();
            return;
        }
        tree.loading = Some(dir.clone());
        let root = self.root.clone();
        tree.token = Cancel::default();
        let token = tree.token.clone();
        tree.task = cx.spawn(async move |this, cx| {
            let worker = token.clone();
            let path = dir.clone();
            let result = cx
                .background_spawn(async move { exclusions::children(&root, &path, &worker) })
                .await;
            let _ = this.update(cx, |s, cx| {
                if token.cancelled() {
                    return;
                }
                s.tree.loading = None;
                match result {
                    Ok(children) if s.tree.nodes.len() + children.len() > 16_384 => {
                        s.error = Some(
                            if i18n::is_chinese() {
                                "请先折叠其他目录，已达到显示上限"
                            } else {
                                "Tree limit reached. Collapse another directory first."
                            }
                            .into(),
                        );
                    }
                    Ok(children) => {
                        if let Some(i) = s.tree.nodes.iter().position(|n| n.path == dir) {
                            s.tree.expanded.insert(dir);
                            Arc::make_mut(&mut s.tree.nodes).splice(i + 1..i + 1, children);
                            s.tree.visible.clear();
                            s.preview(cx);
                        }
                    }
                    Err(error) => s.error = Some(error),
                }
                cx.notify();
            });
        });
        cx.notify();
    }

    pub(super) fn preview(&mut self, cx: &mut Context<Self>) {
        let Some(i) = self.current else { return };
        self.tree.preview_token.cancel();
        self.tree.preview_token = Cancel::default();
        let token = self.tree.preview_token.clone();
        let root = self.root.clone();
        let text = self.draft.items[i].pattern.clone();
        let nodes = self.tree.nodes.clone();
        let files = self.tree.files;
        let included = self.tree.included;
        self.tree.preview = cx.spawn(async move |this, cx| {
            let worker = token.clone();
            let (visible, message) = cx
                .background_spawn(async move {
                    let pattern = Pattern::parse(&root, &text);
                    let mut visible = vec![];
                    for (i, node) in nodes.iter().enumerate() {
                        if worker.cancelled() {
                            break;
                        }
                        let mark = if let Ok(p) = &pattern {
                            if node.dir {
                                if p.includes_dir(&node.path) {
                                    Mark::Full
                                } else if p.may_include_dir(&node.path) {
                                    Mark::Partial
                                } else {
                                    Mark::None
                                }
                            } else if p.matches(&node.path) {
                                Mark::Full
                            } else {
                                Mark::None
                            }
                        } else {
                            Mark::None
                        };
                        if !node.dir && !files {
                            continue;
                        }
                        if i == 0 || !included || mark != Mark::None {
                            visible.push((i, mark));
                        }
                    }
                    (visible, pattern.err())
                })
                .await;
            let _ = this.update(cx, |s, cx| {
                if token.cancelled() {
                    return;
                }
                s.tree.visible = visible;
                s.tree.message = message;
                cx.notify();
            });
        });
    }

    pub(super) fn edit_pattern(
        &mut self,
        include: bool,
        recursive: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(i) = self.current else { return };
        let mut text = self.draft.items[i].pattern.clone();
        for (idx, _) in &self.tree.visible {
            let n = &self.tree.nodes[*idx];
            if !self.tree.selection.contains(&n.path) || (recursive && !n.dir) {
                continue;
            }
            match exclusions::edit(&self.root, &text, &n.path, n.dir, include, recursive) {
                Ok(next) => text = next,
                Err(error) => {
                    self.error = Some(error);
                    cx.notify();
                    return;
                }
            }
        }
        self.error = None;
        self.draft.items[i].pattern = text.clone();
        self.recount(cx);
        self.input.update(cx, |field, cx| {
            field.set_value(text, w, cx);
            field.focus_handle(cx).focus(w, cx);
        });
        self.preview(cx);
        cx.notify();
    }

    fn tree_key(
        &mut self,
        event: &crate::keymap::LocalKey,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let tree = &mut self.tree;
        if tree.visible.is_empty() {
            return;
        }
        let row = tree
            .visible
            .iter()
            .position(|(idx, _)| tree.cursor.as_ref() == Some(&tree.nodes[*idx].path));
        let index = row.unwrap_or(0);
        let node = &tree.nodes[tree.visible[index].0];
        let next = match event.keystroke.key.as_str() {
            "up" => index.saturating_sub(1),
            "home" => 0,
            "end" => tree.visible.len() - 1,
            "down" => row.map_or(0, |i| i + 1),
            "left" if !tree.expanded.contains(&node.path) => tree
                .visible
                .iter()
                .position(|(i, _)| Some(tree.nodes[*i].path.as_path()) == node.path.parent())
                .unwrap_or(0),
            "right" if tree.expanded.contains(&node.path) => index + 1,
            "left" | "right" | "enter" if node.dir => {
                let path = node.path.clone();
                self.toggle_dir(path, cx);
                cx.stop_propagation();
                return;
            }
            _ => return,
        }
        .min(tree.visible.len() - 1);
        tree.select(next, false, event.keystroke.modifiers.shift);
        tree.scroll.scroll_to_item(next, ScrollStrategy::Nearest);
        cx.stop_propagation();
        cx.notify();
    }

    pub(super) fn directory_tree(
        &self,
        w: &Window,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let p = crate::ui_theme::palette(cx);
        let active = self.tree.focus.is_focused(w);
        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .border_1()
            .border_color(rgb(p.border))
            .p(px(3.))
            .track_focus(&self.tree.focus)
            .key_context("ScopeTree")
            .on_action(cx.listener(Self::tree_key))
            .child(
                uniform_list(
                    "scope-tree",
                    self.tree.visible.len(),
                    cx.processor(move |s, range: std::ops::Range<usize>, _, cx| {
                        range
                            .map(|index| {
                                let (key, mark) = s.tree.visible[index];
                                let node = &s.tree.nodes[key];
                                let path = node.path.clone();
                                let dir = node.dir;
                                let selected = s.tree.selection.contains(&path);
                                let expanded = s.tree.expanded.contains(&path)
                                    || s.tree.loading.as_ref() == Some(&path);
                                let root = path.as_os_str().is_empty();
                                let label = if root { &s.root } else { &path }
                                    .file_name()
                                    .unwrap_or_default()
                                    .to_string_lossy()
                                    .to_string();
                                let color = if selected && active || s.tree.included {
                                    p.foreground
                                } else {
                                    match mark {
                                        Mark::None => p.foreground,
                                        Mark::Full => {
                                            crate::ui_theme::color(cx, 0xa5c25c, 0x0a7700)
                                        }
                                        Mark::Partial => {
                                            crate::ui_theme::color(cx, 0x589df6, 0x0032a0)
                                        }
                                    }
                                };
                                h_flex()
                                    .id(("scope-node", index))
                                    .w_full()
                                    .h(px(22.))
                                    .rounded(px(4.))
                                    .pl(px(5. + 19. * path.components().count().min(12) as f32))
                                    .when(selected, |v| {
                                        v.bg(rgb(if active {
                                            p.selection
                                        } else {
                                            p.inactive_selection
                                        }))
                                    })
                                    .when(!selected, |v| v.hover(|v| v.bg(rgb(p.hover))))
                                    .child(
                                        h_flex()
                                            .id(("scope-toggle", index))
                                            .w(px(17.))
                                            .flex_shrink_0()
                                            .justify_center()
                                            .when(dir, |v| {
                                                let path = path.clone();
                                                v.cursor_pointer()
                                                    .child(
                                                        jb_icon(if expanded {
                                                            "chevronDown_dark.svg"
                                                        } else {
                                                            "chevronRight_dark.svg"
                                                        })
                                                        .size(px(12.)),
                                                    )
                                                    .on_click(cx.listener(move |s, _, w, cx| {
                                                        cx.stop_propagation();
                                                        s.tree.focus.focus(w, cx);
                                                        s.toggle_dir(path.clone(), cx);
                                                    }))
                                            }),
                                    )
                                    .when(dir, |v| {
                                        v.child(
                                            img(themed_asset("jb/folder_dark_4x.svg", cx))
                                                .size(px(16.)),
                                        )
                                    })
                                    .when(!dir, |v| {
                                        v.child(img(file_icon(&path, cx)).size(px(16.)))
                                    })
                                    .child(
                                        div()
                                            .pl(px(4.))
                                            .max_w(relative(1.))
                                            .truncate()
                                            .text_color(rgb(color))
                                            .child(label),
                                    )
                                    .when(root, |v| {
                                        v.child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .truncate()
                                                .pl(px(4.))
                                                .text_color(rgb(p.muted))
                                                .child(format!("({})", project_path_text(&s.root))),
                                        )
                                    })
                                    .on_click(cx.listener(move |s, event: &ClickEvent, w, cx| {
                                        s.tree.focus.focus(w, cx);
                                        s.tree.select(
                                            index,
                                            event.modifiers().control,
                                            event.modifiers().shift,
                                        );
                                        if event.click_count() == 2 && dir {
                                            s.toggle_dir(path.clone(), cx);
                                        }
                                        cx.notify();
                                    }))
                            })
                            .collect::<Vec<_>>()
                    }),
                )
                .track_scroll(&self.tree.scroll)
                .size_full(),
            )
    }
}
