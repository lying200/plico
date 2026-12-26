//! Session-local Find tool window. Transfer bounded search snapshots, never editor documents.
use super::*;
use gpui_kit::component::notification::{Notification, NotificationDelivery};
use std::path::Path;

const TAB_LIMIT: usize = 4;

#[derive(Default)]
pub(in crate::ui) struct FindWindow {
    pub(in crate::ui) visible: bool,
    pub(super) new_tab: bool,
    focus: Option<FocusHandle>,
    tabs: Vec<Tab>,
    selected: usize,
    hide_preview: bool,
}
impl FindWindow {
    pub(in crate::ui) fn available(&self) -> bool {
        !self.tabs.is_empty()
    }
    fn current(&self) -> &Tab {
        &self.tabs[self.selected]
    }
    fn active(&mut self) -> &mut Tab {
        &mut self.tabs[self.selected]
    }
    fn activate(&mut self, w: &mut Window, cx: &mut Context<Review>) {
        self.visible = true;
        self.focus
            .get_or_insert_with(|| cx.focus_handle())
            .focus(w, cx);
        cx.notify();
    }
}

struct Tab {
    refresh: Option<RefreshTask>,
    memory: Memory,
    scope: String,
    hits: Vec<Hit>,
    partial: bool,
    groups: Vec<Group>,
    collapsed: HashSet<Row>,
    rows: Vec<Row>,
    selected: Row,
    scroll: UniformListScrollHandle,
}

struct RefreshTask {
    token: Cancel,
    id: std::rc::Rc<()>,
    _task: Task<()>,
}
impl Drop for RefreshTask {
    fn drop(&mut self) {
        self.token.cancel();
    }
}

struct Group {
    path: PathBuf,
    hits: Vec<usize>,
}
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Row {
    Targets,
    Query,
    Found,
    Unclassified,
    Root,
    Folder(usize),
    Hit(usize),
}
impl Row {
    fn branch(self) -> bool {
        !matches!(self, Self::Query | Self::Hit(_))
    }
}
impl Tab {
    fn new(memory: Memory, scope: String, results: Results) -> Self {
        let mut by_path = std::collections::BTreeMap::<&Path, Vec<usize>>::new();
        for (i, hit) in results.hits.iter().enumerate() {
            let parent = hit.path.parent().unwrap_or(Path::new(""));
            by_path.entry(parent).or_default().push(i);
        }
        let groups = by_path
            .into_iter()
            .map(|(path, hits)| Group {
                path: path.to_owned(),
                hits,
            })
            .collect();
        let mut tab = Self {
            refresh: None,
            selected: if results.hits.is_empty() {
                Row::Found
            } else {
                Row::Hit(0)
            },
            memory,
            scope,
            hits: results.hits,
            partial: results.truncated || results.skipped > 0,
            groups,
            collapsed: HashSet::new(),
            rows: vec![],
            scroll: UniformListScrollHandle::new(),
        };
        for (i, g) in tab.groups.iter().enumerate() {
            if !g.hits.contains(&0) {
                tab.collapsed.insert(Row::Folder(i));
            }
        }
        tab.rebuild();
        tab.select(tab.selected);
        tab
    }
    fn rebuild(&mut self) {
        use self::Row::*;
        self.rows.clear();
        self.rows.push(Targets);
        if !self.collapsed.contains(&Targets) {
            self.rows.push(Query);
        }
        for branch in [Found, Unclassified, Root] {
            self.rows.push(branch);
            if self.collapsed.contains(&branch) {
                return;
            }
        }
        for (i, g) in self.groups.iter().enumerate() {
            if !g.path.as_os_str().is_empty() {
                self.rows.push(Folder(i));
                if self.collapsed.contains(&Folder(i)) {
                    continue;
                }
            }
            self.rows.extend(g.hits.iter().copied().map(Hit));
        }
    }
    fn select(&mut self, row: Row) {
        self.selected = row;
        if let Some(i) = self.rows.iter().position(|r| *r == row) {
            self.scroll.scroll_to_item(i, ScrollStrategy::Nearest);
        }
    }
    fn toggle(&mut self, row: Row) {
        if !self.collapsed.remove(&row) {
            self.collapsed.insert(row);
        }
        self.rebuild();
        self.select(row);
    }
    fn expand(&mut self, all: bool) {
        self.collapsed.clear();
        if !all {
            self.collapsed.insert(Row::Unclassified);
            self.selected = Row::Unclassified;
        }
        self.rebuild();
        self.select(self.selected);
    }
    fn step(&mut self, down: bool) {
        let i = self
            .rows
            .iter()
            .position(|r| *r == self.selected)
            .unwrap_or_default();
        self.select(
            self.rows[if down {
                (i + 1).min(self.rows.len() - 1)
            } else {
                i.saturating_sub(1)
            }],
        );
    }
    fn occurrence(&mut self, next: bool) {
        let mut iter = self
            .groups
            .iter()
            .flat_map(|g| g.hits.iter().copied())
            .peekable();
        let mut prev = None;
        let mut target = None;
        while let Some(i) = iter.next() {
            if self.selected == Row::Hit(i) {
                target = if next { iter.peek().copied() } else { prev };
            }
            prev = Some(i);
        }
        let index = target.unwrap_or_else(|| {
            if next {
                self.groups[0].hits[0]
            } else {
                prev.unwrap()
            }
        });
        for r in [Row::Found, Row::Unclassified, Row::Root] {
            self.collapsed.remove(&r);
        }
        if let Some(i) = self.groups.iter().position(|g| g.hits.contains(&index)) {
            self.collapsed.remove(&Row::Folder(i));
        }
        self.rebuild();
        self.select(Row::Hit(index));
    }
    fn title(&self) -> String {
        if i18n::is_chinese() {
            format!("“{}”的匹配项", self.memory.query)
        } else {
            format!("Occurrences of '{}'", self.memory.query)
        }
    }
    fn count(&self, n: usize) -> String {
        let suffix = if self.partial { "+" } else { "" };
        if i18n::is_chinese() {
            format!("{n}{suffix} 个结果")
        } else {
            format!("{n}{suffix} result{}", if n == 1 { "" } else { "s" })
        }
    }
}

impl Panel {
    pub(super) fn send_to_find(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.files_only
            || self.scope_editor.is_some()
            || self.query.read(cx).value().is_empty()
            || self.error.is_some()
        {
            self.send_pending = false;
            return;
        }
        if self.loading {
            if !self.send_pending {
                self.send_pending = true;
                // Keep the continuation inside the same cancellation boundary as the scan.
                let scan = std::mem::replace(&mut self.task, Task::ready(()));
                self.task = cx.spawn_in(w, async move |this, wx| {
                    scan.await;
                    let _ = this.update_in(wx, |s, w, cx| {
                        if s.send_pending && !s.loading {
                            s.send_to_find(w, cx);
                        }
                    });
                });
            }
            return;
        }
        self.send_pending = false;
        let Some(owner) = self.owner.upgrade() else {
            return;
        };
        if owner.read(cx).repo.path != self.root {
            return;
        }
        let new_tab = self.new_tab;
        let find = &owner.read(cx).find_window;
        if new_tab && find.tabs.len() >= TAB_LIMIT && !self.results.hits.is_empty() {
            w.push_notification(
                Notification::info(t("Close a Find tab first (maximum 4)"))
                    .delivery(NotificationDelivery::InApp),
                cx,
            );
            return;
        }
        let (path, line) = self
            .results
            .hits
            .get(self.selected)
            .map(|h| (h.path.clone(), h.line))
            .unwrap_or_default();
        let mut memory = self.memory(&path, line, self.selected, cx);
        memory.from_results = true;
        let scope = match self.mode {
            RangeMode::Project => t("Project").to_owned(),
            RangeMode::Directory => memory.directory.to_string(),
            RangeMode::Named => self
                .scopes
                .selected(false)
                .map(str::to_owned)
                .unwrap_or_else(|| t("All Places").into()),
        };
        self.stop();
        w.close_dialog(cx);
        owner.update(cx, |s, cx| {
            s.search_panel = None;
            s.search_memory = Some(memory.clone());
            if self.results.hits.is_empty() {
                w.push_notification(
                    Notification::info(t("No matches found"))
                        .title(t("Find"))
                        .delivery(NotificationDelivery::InApp),
                    cx,
                );
                return;
            }
            let find = &mut s.find_window;
            let tab = Tab::new(memory, scope, std::mem::take(&mut self.results));
            if !find.available() || new_tab {
                find.selected = find.tabs.len();
                find.tabs.push(tab);
            } else {
                *find.active() = tab;
            }
            s.worktrees_visible = false;
            find.activate(w, cx);
        });
    }
}
impl Review {
    // The filters belong to the tab. Its mask history, however, may predate other searches.
    fn remember_tab(&mut self, mut memory: Memory) {
        if let Some(current) = &self.search_memory {
            memory.masks.clone_from(&current.masks);
        }
        self.search_memory = Some(memory);
    }

    fn edit_find(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.remember_tab(self.find_window.current().memory.clone());
        self.find_in_files(w, cx);
    }

    fn rerun_find(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let root = self.repo.path.clone();
        let tab = self.find_window.active();
        if tab.refresh.is_some() {
            return;
        }
        let request = tab.memory.clone();
        let id = std::rc::Rc::new(());
        let job = id.clone();
        let token = Cancel::default();
        let worker = token.clone();
        let task = cx.spawn_in(w, async move |this, wx| {
            let result = wx
                .background_spawn(async move {
                    let dir = (request.mode == RangeMode::Directory)
                        .then_some(request.directory.as_ref());
                    let options = request.filters.compile(&root, &request.mask, dir)?;
                    scanner::search_snapshot(
                        &root,
                        &request.query,
                        &request.exclude,
                        &options,
                        request.scope.as_ref().map(|s| s.pattern.as_str()),
                        &worker,
                    )
                })
                .await;
            let _ = this.update_in(wx, |s, w, cx| {
                // Tabs can move or close during a scan. Never use a captured index.
                let Some(tab) = s.find_window.tabs.iter_mut().find(|t| {
                    t.refresh
                        .as_ref()
                        .is_some_and(|r| std::rc::Rc::ptr_eq(&r.id, &job))
                }) else {
                    return;
                };
                tab.refresh = None;
                match result {
                    Ok(results) => *tab = Tab::new(tab.memory.clone(), tab.scope.clone(), results),
                    Err(error) => w.push_notification(
                        Notification::error(i18n::scope_error(&error))
                            .title(t("Find"))
                            .delivery(NotificationDelivery::InApp),
                        cx,
                    ),
                }
                cx.notify();
            });
        });
        tab.refresh = Some(RefreshTask {
            token,
            id,
            _task: task,
        });
        self.find_window.activate(w, cx);
    }

    pub(in crate::ui) fn toggle_find_window(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.find_window.visible {
            self.find_window.visible = false;
            self.focus.focus(w, cx);
            cx.notify();
        } else if self.find_window.available() {
            self.worktrees_visible = false;
            self.find_window.activate(w, cx);
        }
    }
    fn close_find_tab(&mut self, i: usize, w: &mut Window, cx: &mut Context<Self>) {
        let find = &mut self.find_window;
        if i >= find.tabs.len() {
            return;
        }
        find.tabs.remove(i);
        if i < find.selected || find.selected == find.tabs.len() {
            find.selected = find.selected.saturating_sub(1);
        }
        if find.available() {
            find.activate(w, cx);
        } else {
            self.toggle_find_window(w, cx);
        }
    }
    fn activate_find_row(&mut self, row: Row, open: bool, w: &mut Window, cx: &mut Context<Self>) {
        if !self.find_window.visible {
            return;
        }
        self.find_window.activate(w, cx);
        let tab = self.find_window.active();
        if !tab.rows.contains(&row) {
            return;
        }
        if !open {
            tab.select(row);
            return;
        }
        match row {
            Row::Hit(i) => {
                tab.select(row);
                let h = &tab.hits[i];
                let (path, line) = (h.path.clone(), h.line);
                let mut memory = tab.memory.clone();
                memory.position = Position {
                    path: path.clone(),
                    line,
                    index: i,
                    offset_in_view: 0.,
                };
                self.remember_tab(memory);
                self.navigate_project_file(self.repo.path.clone(), path, Some(line), true, w, cx);
            }
            Row::Query => self.edit_find(w, cx),
            _ => tab.toggle(row),
        }
    }
    fn next_find(&mut self, next: bool, w: &mut Window, cx: &mut Context<Self>) {
        if self.find_window.current().hits.is_empty() {
            return;
        }
        self.find_window.active().occurrence(next);
        self.activate_find_row(self.find_window.current().selected, true, w, cx);
    }
    fn find_key(&mut self, e: &crate::keymap::LocalKey, w: &mut Window, cx: &mut Context<Self>) {
        if !self.find_window.visible || e.keystroke.modifiers.modified() {
            return;
        }
        let tab = self.find_window.active();
        let row = tab.selected;
        match e.keystroke.key.as_str() {
            "down" => tab.step(true),
            "up" => tab.step(false),
            "left" if row.branch() && !tab.collapsed.contains(&row) => tab.toggle(row),
            "right" if row.branch() && tab.collapsed.contains(&row) => tab.toggle(row),
            "enter" => self.activate_find_row(row, true, w, cx),
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }
}

#[cfg(all(test, feature = "desktop-tests"))]
mod tests;
mod view;
