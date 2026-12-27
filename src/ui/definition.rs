//! On-demand declaration navigation. The source request generation is shared with F4 and Back.
mod hover;
pub(super) use hover::Hover;
mod source;
#[cfg(all(test, feature = "desktop-tests"))]
mod tests;
use super::*;
use crate::definition::{self as lookup, Matches, Request, Scope, Target};
use gpui_kit::component::input::{Editor, EditorState, Position};
use source::Source;
use std::time::Duration;

#[derive(Default)]
pub(super) struct State {
    pending: Option<u64>,
    notice: Option<(Point<Pixels>, &'static str)>,
    timer: Option<Task<()>>,
}

impl State {
    pub(super) fn hint(&self, cx: &App) -> Option<AnyElement> {
        let (anchor, text) = self.notice?;
        let palette = crate::ui_theme::palette(cx);
        Some(
            deferred(
                anchored()
                    .position(anchor - point(px(12.), px(53.)))
                    .snap_to_window_with_margin(px(8.))
                    .child(
                        div()
                            .bg(rgb(palette.panel))
                            .border_1()
                            .border_color(rgb(palette.popup_border))
                            .rounded(px(7.))
                            .shadow_md()
                            .px_3()
                            .py_2()
                            .text_color(rgb(palette.foreground))
                            .text_size(px(13.))
                            .child(t(text)),
                    ),
            )
            .with_priority(110)
            .into_any_element(),
        )
    }
}

#[derive(Clone)]
struct Origin {
    root: PathBuf,
    path: PathBuf,
    drafts: lookup::Drafts,
    scope: Scope,
    project: PathBuf,
    generation: u64,
    anchor: Point<Pixels>,
    focus: FocusHandle,
    editor: Option<source::EditorSnapshot>,
    diff: Option<(Entity<DiffTab>, diff_target::Identity)>,
    from: Option<review_navigation::Place>,
}

impl Origin {
    fn current(&self, s: &Review, cx: &App) -> bool {
        if self.generation != s.source_generation
            || self.project != s.repo.path
            || self
                .editor
                .as_ref()
                .is_some_and(|snapshot| !snapshot.current(cx))
            || s.settings_open
            || s.welcome
        {
            return false;
        }
        if let Some((diff, id)) = &self.diff {
            return s.definition_diff().as_ref() == Some(diff)
                && diff.read(cx).target.identity() == id;
        }
        s.active_file_index()
            .and_then(|i| s.file_tabs.get(i))
            .is_some_and(|tab| {
                let tab = tab.read(cx);
                tab.root() == self.root
                    && tab.path == self.path
                    && tab.definition_editor().as_ref()
                        == self.editor.as_ref().map(|snapshot| &snapshot.editor)
            })
    }
}

impl Review {
    pub(super) fn dismiss_definition(&mut self, cx: &mut Context<Self>) -> bool {
        let pending = self.definition.pending == Some(self.source_generation);
        if pending {
            self.source_token.cancel();
            self.source_generation += 1;
            self.source_task = Task::ready(());
        }
        let visible = pending || self.definition.notice.is_some();
        self.definition = State::default();
        if visible {
            cx.notify()
        }
        visible
    }

    fn definition_notice(
        &mut self,
        anchor: Point<Pixels>,
        message: &'static str,
        cx: &mut Context<Self>,
    ) {
        self.definition.notice = Some((anchor, message));
        self.definition.timer = Some(cx.spawn(async move |owner, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(2600))
                .await;
            let _ = owner.update(cx, |s, cx| {
                s.definition.notice = None;
                cx.notify()
            });
        }));
        cx.notify();
    }

    pub(super) fn go_to_definition(
        &mut self,
        point: Option<Point<Pixels>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.welcome
            || self.operation.busy()
            || self.settings_open
            || self.main_menu_popup.is_some()
            || self.adjacent_menu.is_some()
            || window.has_active_dialog(cx)
        {
            return false;
        }
        let Some(Source {
            mut request,
            anchor,
            focus,
            editor,
            diff,
        }) = self.definition_source(point, window, cx)
        else {
            return false;
        };
        let mut open = lookup::Drafts::default();
        let mut tab_paths = Vec::new();
        if request.scope == Scope::Working {
            // Inactive tabs release their clean editor and no longer appear
            // in Documents. Only an exported declaration needs their text.
            for tab in &self.file_tabs {
                let tab = tab.read(cx);
                if !tab.history && tab.root() == request.root && tab.path != request.path {
                    tab_paths.push(tab.path.clone());
                }
            }
            for doc in self.documents.all() {
                let doc = doc.read(cx);
                if let Some(path) = doc.path_in(&request.root)
                    && path != request.path
                {
                    std::sync::Arc::make_mut(&mut open)
                        .insert(path.to_owned(), doc.editor.read(cx).text().clone());
                }
                if let Some(path) = doc.draft_path(&request.root, cx)
                    && path != request.path
                {
                    std::sync::Arc::make_mut(&mut request.drafts)
                        .insert(path.to_owned(), doc.editor.read(cx).text().clone());
                }
            }
        }
        self.source_token.cancel();
        self.source_token = Cancel::default();
        self.source_generation += 1;
        let generation = self.source_generation;
        let origin = Origin {
            root: request.root.clone(),
            path: request.path.clone(),
            // Keep the exact text used by an open-file call search until
            // the user picks a result, including originally clean files.
            drafts: open.clone(),
            scope: request.scope.clone(),
            project: self.repo.path.clone(),
            generation,
            anchor,
            focus,
            editor,
            diff,
            from: self.review_place(cx),
        };
        let token = self.source_token.clone();
        self.definition.pending = Some(generation);
        self.definition.timer = Some(cx.spawn(async move |owner, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(300))
                .await;
            let _ = owner.update(cx, |s, cx| {
                if s.definition.pending == Some(generation) && s.source_generation == generation {
                    s.definition.notice = Some((anchor, "Looking for declaration…"));
                    cx.notify()
                }
            });
        }));
        self.source_task = cx.spawn_in(window, async move |this, wx| {
            let result = wx
                .background_spawn(async move {
                    if open.is_empty() && tab_paths.is_empty() {
                        lookup::resolve(request, &token)
                    } else {
                        lookup::resolve_open(request, &token, &open, &tab_paths)
                    }
                })
                .await;
            let _ = this.update_in(wx, |s, w, cx| {
                if s.definition.pending != Some(generation) {
                    return;
                }
                s.definition = State::default();
                cx.notify();
                if !origin.current(s, cx) || !origin.focus.is_focused(w) || w.has_active_dialog(cx)
                {
                    return;
                }
                match result {
                    Err(message) => s.definition_notice(anchor, message, cx),
                    Ok(matches) if matches.choose => s.choose_definition(origin, matches, w, cx),
                    Ok(mut matches) => s.open_definition(origin, matches.targets.remove(0), w, cx),
                }
            });
        });
        true
    }

    fn choose_definition(
        &mut self,
        origin: Origin,
        matches: Matches,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let owner = cx.entity().downgrade();
        self.adjacent_position = origin.anchor + point(px(0.), px(18.));
        let title = if matches.usages {
            match (matches.open_files, matches.incomplete) {
                (false, false) => "Calls in This File",
                (true, false) => "Calls in Open Files",
                (_, true) => "Calls (partial results)",
            }
        } else if matches.incomplete {
            "Choose Declaration (partial results)"
        } else {
            "Choose Declaration"
        };
        let focus = origin.focus.clone();
        let menu = gpui_kit::component::menu::PopupMenu::build(window, cx, move |menu, _, _| {
            let mut menu = menu
                .action_context(focus)
                .max_w(px(640.))
                .max_h(px(320.))
                .scrollable(true)
                .item(PopupMenuItem::label(if matches.usages {
                    format!("{}  ·  {}", t(title), matches.targets.len())
                } else {
                    t(title).to_string()
                }));
            for target in matches.targets {
                let label = if matches.usages {
                    format!(
                        "{}:{}:{}    {}",
                        target.path.display(),
                        target.line + 1,
                        target.column + 1,
                        target.signature
                    )
                } else {
                    format!(
                        "{}    {}:{}",
                        target.signature,
                        target.path.display(),
                        target.line + 1
                    )
                };
                let owner = owner.clone();
                let origin = origin.clone();
                menu = menu.item(PopupMenuItem::new(label).on_click(move |_, window, cx| {
                    let _ = owner.update(cx, |s, cx| {
                        s.open_definition(origin.clone(), target.clone(), window, cx)
                    });
                }));
            }
            menu.select_first()
        });
        self.adjacent_subscription = Some(cx.subscribe(&menu, |s, _, _: &DismissEvent, cx| {
            s.adjacent_menu = None;
            cx.notify();
        }));
        menu.read(cx).focus_handle(cx).focus(window, cx);
        self.adjacent_menu = Some(menu);
        cx.notify()
    }

    fn open_definition(
        &mut self,
        origin: Origin,
        target: Target,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !origin.current(self, cx) || w.has_active_dialog(cx) {
            return;
        }
        let position = Position::new(target.line, target.column);
        if target.path == origin.path
            && let Some(snapshot) = &origin.editor
            && !snapshot.projected
        {
            snapshot.editor.update(cx, |e, cx| {
                e.set_cursor_position(position, w, cx);
                e.focus_handle(cx).focus(w, cx);
            });
            self.record_review_navigation(origin.from, cx);
            return;
        }
        if target.path == origin.path
            && let Some((tab, _)) = &origin.diff
        {
            let original = tab.read(cx).navigation_position(cx).0;
            tab.update(cx, |t, cx| {
                t.restore_navigation_position(original, target.line as usize, cx)
            });
            self.record_review_navigation(origin.from, cx);
            return;
        }
        if origin.scope == Scope::Working {
            // A picker can remain open while another surface edits the target.
            // Never apply a coordinate from a superseded draft to its replacement.
            if let Some(doc) = self.documents.get(&origin.root, &target.path) {
                let doc = doc.read(cx);
                let stale = match origin.drafts.get(&target.path) {
                    Some(text) => text != doc.editor.read(cx).text(),
                    None => doc.pending(cx),
                };
                if stale {
                    self.definition_notice(origin.anchor, "Declaration changed. Try again.", cx);
                    return;
                }
            } else if origin.drafts.contains_key(&target.path) {
                self.definition_notice(origin.anchor, "Declaration changed. Try again.", cx);
                return;
            }
            // Opening a permanent tab normally replaces a preview. Keep the
            // caller available for reverse navigation, without pinning its editor.
            if let Some(index) = self.active_file_index()
                && self.file_tabs[index].read(cx).preview
            {
                self.file_tabs[index].update(cx, |tab, _| tab.preview = false);
            }
            self.open_project_file_unrecorded(origin.root, target.path, false, w, cx);
            if let Some(tab) = self.active_file_index().and_then(|i| self.file_tabs.get(i)) {
                tab.update(cx, |t, cx| t.jump_to_position(position, cx));
                self.record_review_navigation(origin.from, cx)
            }
            return;
        }
        let Scope::Revision(revision) = origin.scope.clone() else {
            self.definition_notice(origin.anchor, lookup::NONE, cx);
            return;
        };
        let root = origin.root.clone();
        let path = target.path.clone();
        let title = format!(
            "{}   {}  ·  {}",
            target.path.display(),
            revision.chars().take(8).collect::<String>(),
            t("Read-only declaration")
        );
        let token = self.source_token.clone();
        self.definition.pending = Some(origin.generation);
        self.source_task = cx.spawn_in(w, async move |this, wx| {
            let text = wx
                .background_spawn(async move { lookup::snapshot(&root, &revision, &path, &token) })
                .await;
            let _ = this.update_in(wx, |s, w, cx| {
                if s.definition.pending != Some(origin.generation) {
                    return;
                }
                s.definition = State::default();
                if !origin.current(s, cx) || w.has_active_dialog(cx) {
                    return;
                }
                let Some(text) = text else {
                    s.definition_notice(origin.anchor, lookup::FAILED, cx);
                    return;
                };
                let editor = cx.new(|cx| {
                    let mut state = EditorState::new(w, cx)
                        .default_value(text)
                        .line_number(true)
                        .language(crate::project_view::file_language(&target.path));
                    state.set_readonly(true, cx);
                    state
                });
                let view = editor.clone();
                w.open_dialog(cx, move |dialog, w, _| {
                    dialog
                        .title(title.clone())
                        .centered(true)
                        .w(px(890.).min(w.viewport_size().width - px(42.)))
                        .child(
                            div()
                                .h(px(540.).min(w.viewport_size().height * 0.6))
                                .overflow_hidden()
                                .key_context("DefinitionPreview")
                                .on_action(|e: &crate::keymap::LocalKey, w, cx| {
                                    let k = &e.keystroke;
                                    if k.key == "left" && k.modifiers.control && k.modifiers.alt {
                                        w.close_dialog(cx);
                                        cx.stop_propagation()
                                    }
                                })
                                .child(Editor::new(&view).h_full()),
                        )
                });
                w.on_next_frame(move |w, cx| {
                    editor.update(cx, |state, cx| {
                        state.set_cursor_position(position, w, cx);
                        state.focus_handle(cx).focus(w, cx)
                    })
                });
            });
        });
    }
}
