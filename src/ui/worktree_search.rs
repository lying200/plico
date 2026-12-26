use super::*;
use gpui_kit::component::input::{Enter, MoveDown, MoveUp};
use plico::worktree_search::{self as scanner, Hit, Results};
mod controls;
mod find_window;
pub(super) use find_window::FindWindow;
mod file_list;
mod scope;
use controls::{Filters, RangeMode};
use scanner::exclusions::{NamedScope, Scopes};

const HIT_HEIGHT: f32 = 22.;

// Only the last navigation in this repository session. Never retain snippets or editor state.
#[derive(Clone)]
pub(super) struct Memory {
    query: SharedString,
    exclude: SharedString,
    filters: Filters,
    mask: SharedString,
    masks: Vec<SharedString>,
    directory: SharedString,
    mode: RangeMode,
    scope: Option<NamedScope>,
    from_results: bool,
    position: Position,
}

#[derive(Clone)]
struct Position {
    path: PathBuf,
    line: usize,
    index: usize,
    offset_in_view: f32,
}

impl Position {
    fn locate(&self, hits: &[Hit]) -> usize {
        hits.iter()
            .enumerate()
            .filter(|(_, hit)| hit.path == self.path)
            .min_by_key(|(_, hit)| hit.line.abs_diff(self.line))
            .map_or_else(|| self.index.min(hits.len().saturating_sub(1)), |(i, _)| i)
    }
}

pub(super) struct Panel {
    files_only: bool,
    active: Option<PathBuf>,
    owner: WeakEntity<Review>,
    root: PathBuf,
    query: Entity<InputState>,
    exclude: Entity<InputState>,
    exclude_enabled: bool,
    filters: Filters,
    mask: Entity<InputState>,
    masks: Vec<SharedString>,
    directory: Entity<InputState>,
    mode: RangeMode,
    temporary_visible: bool,
    scopes: Scopes,
    from_results: bool,
    last_scope: Option<String>,
    scope_editor: Option<Entity<scope::Editor>>,
    token: Cancel,
    task: Task<()>,
    loading: bool,
    send_pending: bool,
    new_tab: bool,
    error: Option<String>,
    results: Results,
    selected: usize,
    scroll: UniformListScrollHandle,
    restore: Option<Position>,
    offset_in_view: Option<f32>,
}

impl Drop for Panel {
    fn drop(&mut self) {
        self.token.cancel()
    }
}

impl Panel {
    fn selected_scope(&self) -> Option<NamedScope> {
        let name = self.scopes.selected(false)?;
        self.scopes
            .items
            .iter()
            .find(|item| item.name == name)
            .cloned()
    }
    fn stop(&mut self) {
        self.token.cancel();
        self.task = Task::ready(());
        self.send_pending = false;
    }
    fn update_query(&mut self, cx: &mut Context<Self>) {
        self.stop();
        self.restore = None;
        self.offset_in_view = None;
        self.results = Results::default();
        self.error = None;
        self.selected = 0;
        self.scroll = UniformListScrollHandle::new();
        let text = self.query.read(cx).value();
        self.loading = !text.is_empty();
        cx.notify();
        if !self.loading {
            return;
        }
        let exclude = if self.exclude_enabled {
            self.exclude.read(cx).value()
        } else {
            SharedString::default()
        };
        let filters = self.filters;
        let mask = self.mask.read(cx).value();
        let directory =
            (self.mode == RangeMode::Directory).then(|| self.directory.read(cx).value());
        let root = self.root.clone();
        let files_only = self.files_only;
        let active = self.active.clone();
        let snapshot = self.from_results.then(|| self.selected_scope());
        self.token = Cancel::default();
        let token = self.token.clone();
        self.task = cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(100))
                .await;
            let worker = token.clone();
            let result = cx
                .background_spawn(async move {
                    if files_only {
                        scanner::find_files(&root, &text, active.as_deref(), &worker)
                    } else {
                        let options = filters.compile(&root, &mask, directory.as_deref())?;
                        if let Some(scope) = snapshot {
                            return scanner::search_snapshot(
                                &root,
                                &text,
                                &exclude,
                                &options,
                                scope.as_ref().map(|s| s.pattern.as_str()),
                                &worker,
                            );
                        }
                        scanner::search_with(&root, &text, &exclude, &options, &worker)
                    }
                })
                .await;
            let _ = this.update(cx, |s, cx| s.complete(&token, result, cx));
        });
    }
    fn complete(
        &mut self,
        token: &Cancel,
        result: Result<Results, String>,
        cx: &mut Context<Self>,
    ) {
        if token.cancelled() {
            return;
        }
        self.loading = false;
        match result {
            Ok(results) => {
                if let Some(position) = self.restore.take()
                    && !results.hits.is_empty()
                {
                    self.selected = position.locate(&results.hits);
                    self.offset_in_view = Some(position.offset_in_view);
                }
                self.results = results;
            }
            Err(e) => self.error = Some(e),
        }
        cx.notify();
    }
    fn select(&mut self, down: bool, cx: &mut Context<Self>) {
        cx.stop_propagation();
        let count = if self.files_only {
            self.results.files.len()
        } else {
            self.results.hits.len()
        };
        if count == 0 {
            return;
        }
        self.offset_in_view = None;
        self.selected = (self.selected + if down { 1 } else { count - 1 }) % count;
        self.scroll
            .scroll_to_item(self.selected, ScrollStrategy::Nearest);
        cx.notify();
    }
    fn open(&mut self, index: usize, w: &mut Window, cx: &mut Context<Self>) {
        let (path, line) = if self.files_only {
            let Some(file) = self.results.files.get(index) else {
                return;
            };
            (file.path.clone(), self.results.line)
        } else {
            let Some(hit) = self.results.hits.get(index) else {
                return;
            };
            (hit.path.clone(), Some(hit.line))
        };
        self.stop();
        w.close_dialog(cx);
        let _ = self.owner.update(cx, |s, cx| {
            s.search_panel = None;
            if s.repo.path != self.root {
                return;
            }
            if !self.files_only
                && let Some(line) = line
            {
                s.search_memory = Some(self.memory(&path, line, index, cx));
            }
            s.navigate_project_file(self.root.clone(), path, line, true, w, cx);
        });
    }
    fn memory(&self, path: &std::path::Path, line: usize, index: usize, cx: &App) -> Memory {
        let offset = self.scroll.0.borrow().base_handle.offset().y.as_f32();
        let mask = self.mask.read(cx).value();
        let mut masks = self.masks.clone();
        if self.filters.mask {
            masks.retain(|m| m != &mask);
            masks.insert(0, mask.clone());
            masks.truncate(12);
        }
        Memory {
            query: self.query.read(cx).value(),
            exclude: self.exclude.read(cx).value(),
            filters: self.filters,
            mask,
            masks,
            directory: self.directory.read(cx).value(),
            mode: self.mode,
            scope: self.selected_scope(),
            from_results: self.from_results,
            position: Position {
                path: path.to_path_buf(),
                line,
                index,
                offset_in_view: index as f32 * HIT_HEIGHT + offset,
            },
        }
    }
    fn status(&self, cx: &App) -> String {
        if self.loading {
            return t("Search in progress…").into();
        }
        if let Some(error) = &self.error {
            return match error.as_str() {
                scanner::INVALID_DIRECTORY => t(scanner::INVALID_DIRECTORY).into(),
                scanner::INVALID_MASK => t(scanner::INVALID_MASK).into(),
                scanner::INVALID_REGEX => t(scanner::INVALID_REGEX).into(),
                scanner::INVALID_INPUT => t(scanner::INVALID_INPUT).into(),
                scanner::WSL_FAILED => t(scanner::WSL_FAILED).into(),
                scanner::WSL_TIMEOUT => t(scanner::WSL_TIMEOUT).into(),
                scanner::WSL_PATH => t(scanner::WSL_PATH).into(),
                _ => error.clone(),
            };
        }
        if self.query.read(cx).value().is_empty() {
            return t("Type search query to find in files").into();
        }
        let mut status = if self.results.truncated {
            t("First 500 lines only").into()
        } else if self.results.hits.is_empty() {
            t("No matches found").into()
        } else {
            String::new()
        };
        if self.results.skipped > 0 {
            status.push_str(&format!(
                "   ·   {}  {}",
                t("Skipped due to errors or depth limit"),
                self.results.skipped
            ));
        }
        status
    }
    fn count(&self) -> String {
        let hits = &self.results.hits;
        if hits.is_empty() {
            return String::new();
        }
        // Both scanners emit one contiguous group per file.
        let files = 1 + hits
            .windows(2)
            .filter(|pair| pair[0].path != pair[1].path)
            .count();
        let matches = hits.iter().map(|hit| hit.occurrences).sum::<usize>();
        let extra = if self.results.truncated
            || hits
                .iter()
                .any(|hit| hit.occurrences > scanner::COUNT_LIMIT)
        {
            "+"
        } else {
            ""
        };
        if i18n::is_chinese() {
            format!("{files} 个文件中有 {matches}{extra} 个匹配项")
        } else {
            let noun = if matches == 1 { "match" } else { "matches" };
            let plural = if files == 1 { "" } else { "s" };
            format!("{matches}{extra} {noun} in {files} file{plural}")
        }
    }

    fn preview(hit: &Hit, height: f32, title: bool, cx: &App) -> impl IntoElement + use<> {
        let p = crate::ui_theme::palette(cx);
        let size = crate::ui_font::editor_size(cx);
        let line_height = (size.as_f32() * 1.7).round().max(22.);
        let visible = ((height - if title { 37. } else { 0. }) / line_height)
            .floor()
            .max(1.) as usize;
        let selected = hit.line - hit.context_start;
        let first = selected
            .saturating_sub(visible / 2)
            .min(hit.context.len().saturating_sub(visible));
        let gutter = px(34. + (hit.line + 1).to_string().len().saturating_sub(2) as f32 * 10.);
        let parent = hit
            .path
            .parent()
            .unwrap_or(std::path::Path::new(""))
            .display()
            .to_string();
        let name = hit
            .path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let line_color = rgb(crate::ui_theme::color(cx, 0x1f2024, 0xf2f5fa));
        let line_numbers = rgb(crate::ui_theme::color(cx, 0x535962, 0x858a94));
        let border = rgb(p.popup_border);
        v_flex()
            .when(title, |v| v.h(px(height)))
            .when(!title, |v| v.size_full())
            .overflow_hidden()
            .when(title, |v| {
                v.child(div().mx(px(12.)).h(px(1.)).bg(border)).child(
                    h_flex()
                        .px(px(23.))
                        .h(px(36.))
                        .gap_2()
                        .child(div().max_w(relative(0.52)).truncate().child(name))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_color(rgb(crate::ui_theme::color(cx, 0x787e89, 0x666c75)))
                                .child(parent),
                        ),
                )
            })
            .child(
                v_flex()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .bg(rgb(p.background))
                    .font_family(crate::ui_font::editor_family(cx))
                    .text_size(size)
                    .line_height(px(line_height))
                    .children(
                        hit.context
                            .iter()
                            .enumerate()
                            .skip(first)
                            .take(visible)
                            .map(|(i, text)| {
                                let current = i == selected;
                                h_flex()
                                    .h(px(line_height))
                                    .flex_shrink_0()
                                    .when(current, |row| row.bg(line_color))
                                    .child(
                                        div()
                                            .w(gutter)
                                            .h_full()
                                            .flex_shrink_0()
                                            .pr(px(9.))
                                            .text_right()
                                            .border_r_1()
                                            .border_color(border)
                                            .text_color(if current {
                                                rgb(p.muted)
                                            } else {
                                                line_numbers
                                            })
                                            .child((hit.context_start + i + 1).to_string()),
                                    )
                                    .child(
                                        div()
                                            .pl(px(2.))
                                            .flex_1()
                                            .min_w_0()
                                            .whitespace_nowrap()
                                            .overflow_hidden()
                                            .when(current, |v| v.child(highlighted(hit, true, cx)))
                                            .when(!current, |v| v.child(text.clone())),
                                    )
                            }),
                    )
                    .child(div().flex_1().w(gutter).border_r_1().border_color(border)),
            )
    }

    fn list(&self, height: f32, cx: &Context<Self>) -> impl IntoElement + use<> {
        let p = crate::ui_theme::palette(cx);
        let selected = rgb(crate::ui_theme::color(cx, 0x2a4572, 0xd0dffe));
        let muted = rgb(crate::ui_theme::color(cx, 0x787e89, 0x666c75));
        uniform_list(
            "worktree-results",
            self.results.hits.len(),
            cx.processor(move |s, range: std::ops::Range<usize>, _, cx| {
                range
                    .map(|i| {
                        let hit = &s.results.hits[i];
                        let label = format!("{} {}", hit.path.display(), hit.line + 1);
                        h_flex()
                            .id(("search-hit", i))
                            .w_full()
                            .h(px(HIT_HEIGHT))
                            .line_height(px(20.))
                            .rounded(px(4.))
                            .px(px(9.))
                            .gap_2()
                            .cursor_pointer()
                            .when(i == s.selected, |row| row.bg(selected))
                            .when(i != s.selected, |row| row.hover(|v| v.bg(rgb(p.hover))))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .child(highlighted(hit, false, cx)),
                            )
                            .child(
                                div()
                                    .max_w(relative(0.48))
                                    .truncate()
                                    .when(i != s.selected, |v| v.text_color(muted))
                                    .child(label),
                            )
                            .on_click(cx.listener(move |s, event: &ClickEvent, w, cx| {
                                s.selected = i;
                                s.offset_in_view = None;
                                if event.click_count() == 2 {
                                    s.open(i, w, cx)
                                } else {
                                    s.query.read(cx).focus_handle(cx).focus(w, cx);
                                    cx.notify();
                                }
                            }))
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .h(px(height))
        .track_scroll(&self.scroll)
    }
}

fn highlighted(hit: &Hit, preview: bool, cx: &App) -> StyledText {
    let bg = if preview {
        crate::ui_theme::color(cx, 0x325b4b, 0xc6e9ce)
    } else {
        crate::ui_theme::color(cx, 0xbb974e, 0xffdf96)
    };
    StyledText::new(hit.text.clone()).with_highlights([(
        hit.matched.clone(),
        HighlightStyle {
            background_color: Some(rgb(bg).into()),
            color: (!preview).then(|| rgb(0x080808).into()),
            ..Default::default()
        },
    )])
}

impl Render for Panel {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = crate::ui_theme::palette(cx);
        let height = (w.viewport_size().height.as_f32() - 58.).clamp(330., 783.);
        let body = height - 111. - 38. - if self.temporary_visible { 32. } else { 0. };
        let list_height = (body * 0.33).round();
        if let Some(offset) = self.offset_in_view.take() {
            let y = offset.clamp(0., list_height - HIT_HEIGHT) - self.selected as f32 * HIT_HEIGHT;
            self.scroll
                .0
                .borrow()
                .base_handle
                .set_offset(point(px(0.), px(y.min(0.))));
        }
        let current = self.results.hits.get(self.selected);
        let status = self.status(cx);
        let background = rgb(crate::ui_theme::color(cx, 0x26282c, 0xf7f8fa));

        let muted = rgb(crate::ui_theme::color(cx, 0x787e89, 0x666c75));
        let outline = rgb(crate::ui_theme::color(cx, 0x50535c, 0xb4b8bf));
        let focus = rgb(crate::ui_theme::color(cx, 0x3574f0, 0x315fbd));
        let input = |field: &Entity<InputState>| {
            let focused = field.read(cx).focus_handle(cx).is_focused(w);
            Input::new(field)
                .focus_bordered(false)
                .rounded(px(4.))
                .border_color(if focused { focus } else { outline })
                .when(focused, |input| input.border_2())
                .cleanable(true)
        };
        let query = input(&self.query)
            .prefix(jb_icon("search_dark.svg"))
            .min_h(px(32.))
            .w_full();

        let panel = v_flex()
            .flex_shrink_0()
            .w_full()
            .bg(background)
            .text_color(rgb(p.foreground))
            .text_size(px(12.))
            .capture_action(cx.listener(|s, _: &MoveDown, _, cx| s.select(true, cx)))
            .capture_action(cx.listener(|s, _: &MoveUp, _, cx| s.select(false, cx)))
            .key_context("SearchPanel")
            .on_action(cx.listener(|s, _: &crate::keymap::LocalKey, w, cx| {
                if s.files_only {
                    s.open(s.selected, w, cx);
                } else {
                    s.send_to_find(w, cx);
                }
            }))
            .capture_action(cx.listener(|s, key: &Enter, w, cx| {
                if key.secondary {
                    cx.propagate();
                    return;
                }
                cx.stop_propagation();
                s.open(s.selected, w, cx);
            }));
        if self.files_only {
            return self.file_list(panel, query, w, cx);
        }
        panel
            .h(px(height))
            .child(self.header(w, cx))
            .child(
                h_flex()
                    .h(px(38.))
                    .px(px(6.))
                    .child(query.suffix(self.options(cx))),
            )
            .child(self.range_row(w, cx))
            .when(self.temporary_visible, |v| {
                v.child(
                    h_flex()
                        .h(px(32.))
                        .px(px(20.))
                        .gap_2()
                        .child(t("Temporary exclusions"))
                        .child(input(&self.exclude).small()),
                )
            })
            .when_some(current, |v, hit| {
                v.child(
                    div()
                        .h(px(list_height))
                        .pl(px(8.))
                        .pr(px(22.))
                        .child(self.list(list_height, cx)),
                )
                .child(Self::preview(hit, body - list_height, true, cx))
            })
            .when(current.is_none(), |v| {
                v.child(
                    h_flex()
                        .h(px(body))
                        .px_5()
                        .justify_center()
                        .text_color(if self.error.is_some() {
                            rgb(p.error)
                        } else {
                            muted
                        })
                        .child(div().whitespace_normal().child(status.clone())),
                )
            })
            .child(
                h_flex()
                    .h(px(38.))
                    .px(px(20.))
                    .gap_3()
                    .text_color(muted)
                    .child(
                        crate::ui_style::checkbox("search-new-tab", cx)
                            .checked(self.new_tab)
                            .label(t("Open results in new tab"))
                            .on_click(cx.listener(|s, checked, _, cx| {
                                s.new_tab = *checked;
                                let _ = s
                                    .owner
                                    .update(cx, |owner, _| owner.find_window.new_tab = *checked);
                                cx.notify();
                            })),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .when(current.is_some(), |v| v.child(status.clone())),
                    )
                    .child(crate::keymap::local_hint("", "SearchPanel", "Results", cx))
                    .child(
                        Button::new("search-open")
                            .h(px(28.))
                            .px(px(13.))
                            .rounded(px(4.))
                            .border_color(outline)
                            .label(t("Open in Find Window"))
                            .disabled(
                                self.query.read(cx).value().is_empty() || self.error.is_some(),
                            )
                            .on_click(cx.listener(|s, _, w, cx| s.send_to_find(w, cx))),
                    ),
            )
    }
}

impl Review {
    pub(super) fn close_worktree_search(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(panel) = self.search_panel.take().and_then(|p| p.upgrade()) {
            panel.update(cx, |s, cx| {
                s.stop();
                if let Some(editor) = s.scope_editor.take() {
                    editor.read(cx).stop();
                    if editor.read(cx).naming.is_some() {
                        w.close_dialog(cx);
                    }
                    w.close_dialog(cx);
                }
            });
            w.close_dialog(cx);
        }
    }
    pub(super) fn find_in_files(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.open_search(false, w, cx)
    }
    pub(super) fn open_search(&mut self, files_only: bool, w: &mut Window, cx: &mut Context<Self>) {
        if self.welcome || self.settings_open || w.has_active_dialog(cx) {
            return;
        }
        self.dismiss_repository_menu(cx);
        let owner = cx.entity().downgrade();
        let memory = self.search_memory.as_ref().filter(|_| !files_only);
        let panel = cx.new(|cx| {
            let query = cx.new(|cx| {
                InputState::new(w, cx)
                    .default_value(memory.map(|m| m.query.clone()).unwrap_or_default())
            });
            let exclude = cx.new(|cx| {
                InputState::new(w, cx)
                    .placeholder(t("e.g. generated, *.map"))
                    .default_value(memory.map(|m| m.exclude.clone()).unwrap_or_default())
            });
            let mask = cx.new(|cx| {
                InputState::new(w, cx).default_value(
                    memory
                        .map(|m| m.mask.clone())
                        .unwrap_or_else(|| "*.xml".into()),
                )
            });
            let directory = cx.new(|cx| {
                InputState::new(w, cx)
                    .default_value(memory.map(|m| m.directory.clone()).unwrap_or_default())
            });
            let mut scopes = Scopes::load(&self.repo.path).unwrap_or_default();
            let original = memory.filter(|m| m.from_results);
            let mode = if let Some(saved) = original {
                let name = saved
                    .scope
                    .as_ref()
                    .filter(|scope| scopes.items.iter().any(|s| s.name == scope.name))
                    .map(|scope| scope.name.clone());
                scopes.select(false, name);
                saved.mode
            } else if scopes.selected(files_only).is_some() {
                RangeMode::Named
            } else if memory.is_some_and(|m| m.mode == RangeMode::Directory) {
                RangeMode::Directory
            } else {
                RangeMode::Project
            };
            for field in [&query, &exclude, &mask, &directory] {
                cx.subscribe(field, |s: &mut Panel, field, event: &InputEvent, cx| {
                    if matches!(event, InputEvent::Change) {
                        if field == s.exclude {
                            s.exclude_enabled = !field.read(cx).value().is_empty();
                        }
                        s.update_query(cx)
                    } else if matches!(event, InputEvent::Focus | InputEvent::Blur) {
                        cx.notify();
                    }
                })
                .detach();
            }
            Panel {
                files_only,
                active: self
                    .active_file_index()
                    .and_then(|i| self.file_tabs.get(i))
                    .map(|file| file.read(cx))
                    .filter(|file| file.root() == self.repo.path)
                    .map(|file| file.path.clone()),
                owner,
                root: self.repo.path.clone(),
                query,
                exclude,
                exclude_enabled: memory.is_some_and(|m| !m.exclude.is_empty()),
                temporary_visible: memory.is_some_and(|m| !m.exclude.is_empty()),
                filters: memory.map(|m| m.filters).unwrap_or_default(),
                mask,
                directory,
                mode,
                from_results: original.is_some(),
                last_scope: scopes.selected(files_only).map(str::to_owned),
                scopes,
                masks: memory
                    .map(|m| m.masks.clone())
                    .unwrap_or_else(|| vec!["*.xml".into(), "*.html".into(), "*.css".into()]),
                scope_editor: None,
                token: Cancel::default(),
                task: Task::ready(()),
                loading: false,
                send_pending: false,
                new_tab: self.find_window.new_tab,
                error: None,
                results: Results::default(),
                selected: 0,
                scroll: UniformListScrollHandle::new(),
                restore: None,
                offset_in_view: None,
            }
        });
        if let Some(memory) = memory {
            panel.update(cx, |s, cx| {
                s.query.update(cx, |q, cx| q.select_all(w, cx));
                s.update_query(cx);
                s.restore = Some(memory.position.clone());
            });
        }
        let focus = panel.read(cx).query.read(cx).focus_handle(cx);
        self.search_panel = Some(panel.downgrade());
        w.open_dialog(cx, move |dialog, w, _| {
            let close = panel.clone();
            let dialog = if files_only {
                let height = w.viewport_size().height.as_f32();
                dialog
                    .w(px(700.))
                    .margin_top(px(((height - 600.) * 0.5).max(22.)))
            } else {
                dialog.centered(true).w(px(640.))
            };
            dialog
                .p_0()
                .close_button(false)
                .rounded(px(2.))
                .child(panel.clone())
                .on_close(move |_, _, cx| {
                    close.update(cx, |s, _| s.stop());
                })
        });
        focus.focus(w, cx);
    }
}

#[cfg(all(test, feature = "desktop-tests"))]
mod tests {
    extern crate gpui_kit as gpui;
    use super::*;
    use core::prelude::v1::test;
    use gpui::component::Root;
    use std::{fs, time::Duration};

    fn tap(cx: &mut gpui::VisualTestContext) {
        cx.simulate_modifiers_change(Modifiers {
            shift: true,
            ..Default::default()
        });
        cx.simulate_modifiers_change(Default::default());
    }

    fn settle(cx: &mut gpui::VisualTestContext) {
        cx.run_until_parked();
        cx.executor().advance_clock(Duration::from_millis(350));
        cx.run_until_parked();
        cx.update(|w, cx| w.draw(cx).clear(cx));
    }

    #[gpui::test]
    fn quick_file_gesture_focus_selection_and_draft(cx: &mut gpui::TestAppContext) {
        let root = std::env::temp_dir().join(format!("plico-quick-file-{}", std::process::id()));
        for dir in ["src", "tests"] {
            fs::create_dir_all(root.join(dir)).unwrap();
            fs::write(root.join(dir).join("Demo.txt"), "one\ntwo\nthree").unwrap();
        }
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
                s.repo = Repository::new(&root);
                s.focus.focus(w, cx);
                cx.notify();
            })
        });
        settle(cx);
        let shift = Modifiers {
            shift: true,
            ..Default::default()
        };
        cx.simulate_modifiers_change(shift);
        cx.simulate_keystrokes("shift-a");
        cx.simulate_modifiers_change(Default::default());
        tap(cx);
        cx.update(|w, cx| assert!(!w.has_active_dialog(cx)));
        cx.simulate_modifiers_change(shift);
        cx.simulate_click(gpui::point(px(4.), px(4.)), shift);
        cx.simulate_modifiers_change(Default::default());
        tap(cx);
        cx.update(|w, cx| assert!(!w.has_active_dialog(cx)));
        cx.simulate_keystrokes("ctrl-f");
        settle(cx);
        tap(cx);
        cx.update(|w, cx| assert!(!w.has_active_dialog(cx)));
        tap(cx);
        settle(cx);
        let panel = review.read_with(cx, |s, _| {
            s.search_panel.as_ref().unwrap().upgrade().unwrap()
        });
        cx.update(|w, cx| {
            assert!(panel.read(cx).files_only);
            assert!(panel.read(cx).query.read(cx).focus_handle(cx).is_focused(w));
        });
        tap(cx);
        tap(cx);
        cx.simulate_input("pending");
        let pending = panel.read_with(cx, |p, _| p.token.clone());
        cx.simulate_keystrokes("escape");
        settle(cx);
        assert!(pending.cancelled());
        cx.update(|w, cx| {
            assert!(!w.has_active_dialog(cx));
            assert!(
                review
                    .read(cx)
                    .filter_search
                    .read(cx)
                    .focus_handle(cx)
                    .is_focused(w)
            );
        });
        tap(cx);
        tap(cx);
        settle(cx);
        cx.simulate_input("De");
        let panel = review.read_with(cx, |s, _| {
            s.search_panel.as_ref().unwrap().upgrade().unwrap()
        });
        let pending = panel.read_with(cx, |p, _| p.token.clone());
        cx.simulate_input("mo:3");
        settle(cx);
        panel.update(cx, |p, cx| {
            assert!(pending.cancelled());
            p.complete(&pending, Ok(Results::default()), cx);
            assert_eq!(p.results.files.len(), 2);
        });
        cx.simulate_keystrokes("down up down enter");
        settle(cx);
        let editor = review.read_with(cx, |s, cx| {
            let doc = s
                .documents
                .get(&root, std::path::Path::new("tests/Demo.txt"))
                .unwrap();
            doc.read(cx).editor.clone()
        });
        editor.read_with(cx, |e, _| assert_eq!(e.cursor_position().line, 2));
        cx.simulate_input("draft ");
        tap(cx);
        tap(cx);
        settle(cx);
        cx.simulate_input("tests/Demo:2");
        settle(cx);
        // Advancing the executor fires the search debounce, but the dialog's
        // slide animation uses wall time. Recheck the row after hovering.
        let start = std::time::Instant::now();
        let mut row = cx.debug_bounds("quick-file-0").unwrap();
        let position = loop {
            cx.simulate_mouse_move(row.center(), None, Default::default());
            cx.update(|w, cx| w.draw(cx).clear(cx));
            let next = cx.debug_bounds("quick-file-0").unwrap();
            if row == next {
                break next.center();
            }
            assert!(
                start.elapsed() < Duration::from_secs(3),
                "quick file row still moving: {row:?} -> {next:?}"
            );
            row = next;
        };
        cx.simulate_click(position, Default::default());
        settle(cx);
        cx.update(|w, cx| assert!(!w.has_active_dialog(cx)));
        review.read_with(cx, |s, cx| {
            assert_eq!(s.file_tabs.len(), 1);
            assert!(s.file_tabs[0].read(cx).dirty(cx));
            assert!(editor.read(cx).text().to_string().contains("draft "));
            assert_eq!(editor.read(cx).cursor_position().line, 1);
        });
        cx.simulate_keystrokes("ctrl-shift-f");
        settle(cx);
        review.read_with(cx, |s, cx| {
            assert!(
                !s.search_panel
                    .as_ref()
                    .unwrap()
                    .upgrade()
                    .unwrap()
                    .read(cx)
                    .files_only
            )
        });
        cx.simulate_keystrokes("escape");
        fs::remove_dir_all(root).unwrap();
    }

    #[gpui::test]
    fn shared_project_scope_validates_saves_and_clears(cx: &mut gpui::TestAppContext) {
        let root = std::env::temp_dir().join(format!("plico-scope-{}", std::process::id()));
        for dir in ["生成 目录", "tests", "src"] {
            fs::create_dir_all(root.join(dir)).unwrap();
            fs::write(root.join(dir).join("Demo.txt"), "needle").unwrap();
        }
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
                s.repo = Repository::new(&root);
                s.focus.focus(w, cx);
                cx.notify();
            })
        });
        settle(cx);
        cx.simulate_keystrokes("ctrl-shift-f");
        settle(cx);
        cx.simulate_input("needle");
        settle(cx);
        let panel = review.read_with(cx, |s, _| {
            s.search_panel.as_ref().unwrap().upgrade().unwrap()
        });
        let token = panel.read_with(cx, |p, _| p.token.clone());
        let mut scopes = Scopes::default();
        scopes.items.push(scanner::exclusions::NamedScope {
            name: "Local files".into(),
            pattern: "!file:生成 目录//*".into(),
        });
        scopes.save(&root).unwrap();
        cx.update(|w, cx| {
            panel.update(cx, |p, cx| {
                p.choose(RangeMode::Named, Some("Local files".into()), w, cx)
            })
        });
        settle(cx);
        assert!(token.cancelled());
        panel.read_with(cx, |p, _| assert_eq!(p.results.hits.len(), 2));
        cx.update(|w, cx| panel.update(cx, |s, cx| s.toggle_mask(true, w, cx)));
        cx.simulate_input("*.txt,!Demo.*");
        settle(cx);
        panel.read_with(cx, |p, cx| {
            assert_eq!(p.mask.read(cx).value(), "*.txt,!Demo.*");
            assert!(p.results.hits.is_empty());
        });
        cx.update(|w, cx| panel.update(cx, |s, cx| s.toggle_mask(false, w, cx)));
        settle(cx);
        panel.read_with(cx, |p, _| assert_eq!(p.results.hits.len(), 2));
        cx.simulate_keystrokes("escape");
        settle(cx);
        tap(cx);
        tap(cx);
        settle(cx);
        cx.simulate_input("Demo");
        settle(cx);
        let files = review.read_with(cx, |s, _| {
            s.search_panel.as_ref().unwrap().upgrade().unwrap()
        });
        files.read_with(cx, |p, _| assert_eq!(p.results.files.len(), 3));
        cx.update(|w, cx| {
            files.update(cx, |s, cx| {
                s.choose(RangeMode::Named, Some("Local files".into()), w, cx)
            })
        });
        settle(cx);
        files.read_with(cx, |p, _| assert_eq!(p.results.files.len(), 2));
        cx.update(|w, cx| files.update(cx, |s, cx| s.choose(RangeMode::Named, None, w, cx)));
        settle(cx);
        files.read_with(cx, |p, _| assert_eq!(p.results.files.len(), 3));
        assert_eq!(
            Scopes::load(&root).unwrap().text.as_deref(),
            Some("Local files")
        );
        cx.update(|w, cx| files.update(cx, |s, cx| s.edit_scope(w, cx)));
        settle(cx);
        cx.update(|w, cx| {
            review.update(cx, |s, cx| s.open_repository(root.join("src"), w, cx));
            assert!(!w.has_active_dialog(cx));
        });
        cx.run_until_parked();
        fs::remove_dir_all(root).unwrap();
    }

    #[gpui::test]
    fn local_find_empty_query_and_repository_change(cx: &mut gpui::TestAppContext) {
        let root = std::env::temp_dir().join(format!("plico-search-switch-{}", std::process::id()));
        fs::create_dir_all(root.join("other")).unwrap();
        fs::write(root.join("demo.txt"), "needle").unwrap();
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
                s.repo = Repository::new(&root);
                s.focus.focus(w, cx);
                cx.notify();
            })
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("ctrl-f");
        cx.update(|w, cx| {
            assert!(!w.has_active_dialog(cx));
            assert!(
                review
                    .read(cx)
                    .filter_search
                    .read(cx)
                    .focus_handle(cx)
                    .is_focused(w)
            );
        });
        cx.simulate_keystrokes("ctrl-shift-f");
        cx.run_until_parked();
        let panel = review.read_with(cx, |s, _| {
            s.search_panel.as_ref().unwrap().upgrade().unwrap()
        });
        cx.simulate_input("x");
        let pending = panel.read_with(cx, |s, _| s.token.clone());
        cx.simulate_keystrokes("backspace");
        panel.read_with(cx, |s, _| {
            assert!(pending.cancelled() && !s.loading && s.results.hits.is_empty())
        });
        cx.simulate_input("needle");
        settle(cx);
        cx.simulate_keystrokes("enter");
        settle(cx);
        review.read_with(cx, |s, _| assert!(s.search_memory.is_some()));
        cx.simulate_keystrokes("ctrl-shift-f");
        settle(cx);
        cx.simulate_keystrokes("ctrl-enter");
        settle(cx);
        review.read_with(cx, |s, _| assert!(s.find_window.available()));
        cx.simulate_keystrokes("ctrl-shift-f");
        cx.run_until_parked();
        let panel = review.read_with(cx, |s, _| {
            s.search_panel.as_ref().unwrap().upgrade().unwrap()
        });
        cx.simulate_input("pending");
        let pending = panel.read_with(cx, |s, _| s.token.clone());
        cx.update(|w, cx| {
            review.update(cx, |s, cx| s.open_repository(root.join("other"), w, cx));
            assert!(!w.has_active_dialog(cx));
        });
        assert!(pending.cancelled());
        cx.run_until_parked();
        review.read_with(cx, |s, _| {
            assert_eq!(s.repo.path, root.join("other"));
            assert!(s.search_memory.is_none());
            assert!(!s.find_window.available());
        });
        fs::remove_dir_all(root).unwrap();
    }

    #[gpui::test]
    fn shortcut_replaces_requests_and_reuses_dirty_editor(cx: &mut gpui::TestAppContext) {
        let root = std::env::temp_dir().join(format!("plico-search-view-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("demo.txt"), "one\nneedle\nthree\nneedle\n").unwrap();
        cx.update(gpui::component::init);
        cx.update(crate::ui::init);
        let mut review = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| Review::new(PathBuf::new(), 100, None, window, cx));
            review = Some(view.clone());
            Root::new(view, window, cx)
        });
        let review = review.unwrap();
        cx.update(|w, cx| {
            review.update(cx, |s, cx| {
                s.welcome = false;
                s.repo = Repository::new(&root);
                s.focus.focus(w, cx);
                cx.notify();
            })
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("ctrl-shift-f");
        cx.run_until_parked();
        let panel = review.read_with(cx, |s, _| {
            s.search_panel.as_ref().unwrap().upgrade().unwrap()
        });
        cx.update(|w, cx| assert!(panel.read(cx).query.read(cx).focus_handle(cx).is_focused(w)));
        cx.simulate_input("nee");
        let old = panel.read_with(cx, |p, _| p.token.clone());
        cx.simulate_input("dle");
        panel.update(cx, |p, cx| {
            assert!(old.cancelled());
            p.complete(&old, Err("late".into()), cx);
            assert!(p.loading && p.error.is_none());
        });
        cx.run_until_parked();
        cx.executor().advance_clock(Duration::from_millis(120));
        cx.run_until_parked();
        panel.update(cx, |p, cx| {
            p.complete(&old, Ok(Results::default()), cx);
            assert_eq!(p.results.hits.len(), 2);
            assert_eq!(
                p.results.hits[0].context,
                ["one", "", "three", "needle", ""]
            );
        });
        cx.simulate_keystrokes("down");
        panel.read_with(cx, |p, _| {
            let hit = &p.results.hits[p.selected];
            assert_eq!(hit.line, 3);
            assert_eq!(hit.context, ["one", "needle", "three", "", ""]);
        });
        let exclude = panel.read_with(cx, |p, _| p.exclude.clone());
        cx.update(|w, cx| {
            exclude.update(cx, |field, cx| {
                field.set_value("生成 目录, *.map", w, cx);
                cx.emit(InputEvent::Change);
            })
        });
        settle(cx);
        cx.simulate_keystrokes("down enter");
        cx.run_until_parked();
        cx.update(|w, cx| {
            assert!(!w.has_active_dialog(cx));
            let _ = w.draw(cx);
        });
        let editor = review.read_with(cx, |s, cx| {
            let doc = s
                .documents
                .get(&root, std::path::Path::new("demo.txt"))
                .unwrap();
            doc.read(cx).editor.clone()
        });
        editor.read_with(cx, |s, _| assert_eq!(s.cursor_position().line, 3));
        cx.simulate_input("draft ");
        tap(cx);
        tap(cx);
        settle(cx);
        review.read_with(cx, |s, cx| {
            let panel = s.search_panel.as_ref().unwrap().upgrade().unwrap();
            assert!(panel.read(cx).files_only);
            assert!(panel.read(cx).query.read(cx).value().is_empty());
            assert!(panel.read(cx).exclude.read(cx).value().is_empty());
        });
        cx.simulate_keystrokes("escape");
        settle(cx);
        cx.simulate_keystrokes("ctrl-shift-f");
        settle(cx);
        let reopened = review.read_with(cx, |s, _| {
            s.search_panel.as_ref().unwrap().upgrade().unwrap()
        });
        reopened.read_with(cx, |p, cx| {
            assert_eq!(p.query.read(cx).value(), "needle");
            assert_eq!(p.exclude.read(cx).value(), "生成 目录, *.map");
            assert!(p.exclude_enabled);
            assert_eq!(p.results.hits[p.selected].line, 3);
        });
        cx.simulate_input("need");
        reopened.read_with(cx, |p, cx| assert_eq!(p.query.read(cx).value(), "need"));
        cx.run_until_parked();
        cx.executor().advance_clock(Duration::from_millis(120));
        cx.run_until_parked();
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        cx.update(|w, cx| {
            let _ = w.draw(cx);
        });
        review.read_with(cx, |s, cx| {
            assert_eq!(s.file_tabs.len(), 1);
            assert!(s.file_tabs[0].read(cx).dirty(cx));
            assert!(editor.read(cx).text().to_string().contains("draft "));
            assert_eq!(editor.read(cx).cursor_position().line, 1);
        });
        for (key, line) in [("ctrl-alt-left", 3), ("ctrl-alt-right", 1)] {
            cx.simulate_keystrokes(key);
            cx.run_until_parked();
            review.read_with(cx, |s, cx| {
                assert_eq!(s.file_tabs.len(), 1);
                assert!(s.file_tabs[0].read(cx).dirty(cx));
                assert_eq!(editor.read(cx).cursor_position().line, line);
                assert_eq!(s.search_memory.as_ref().unwrap().query, "need");
            });
        }
        cx.simulate_keystrokes("ctrl-shift-f");
        cx.run_until_parked();
        cx.simulate_input("abc");
        let pending = review.read_with(cx, |s, cx| {
            s.search_panel
                .as_ref()
                .unwrap()
                .upgrade()
                .unwrap()
                .read(cx)
                .token
                .clone()
        });
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(pending.cancelled());
        cx.update(|w, cx| assert!(!w.has_active_dialog(cx)));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn restore_uses_current_hits_not_previous_indices() {
        let position = Position {
            path: "target".into(),
            line: 12,
            index: 4,
            offset_in_view: 2.,
        };
        let hit = |name: &str, line| Hit {
            path: name.into(),
            line,
            text: String::new(),
            matched: 0..0,
            occurrences: 1,
            context: vec![],
            context_start: 0,
        };
        let mut hits = vec![
            hit("other", 12),
            hit("target", 2),
            hit("target", 13),
            hit("target", 12),
        ];
        assert_eq!(position.locate(&hits), 3);
        hits.pop();
        assert_eq!(position.locate(&hits), 2);
        hits.truncate(1);
        assert_eq!(position.locate(&hits), 0);
        assert_eq!(position.locate(&[]), 0);
    }
}
