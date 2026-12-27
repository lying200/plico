//! Independent workspace tool window; opening a comparison does not select a Log row.
use gpui_kit::component::{
    Disableable as _, Icon, Sizable as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{InputEvent, Textarea, TextareaState},
    menu::{ContextMenuExt as _, PopupMenuItem},
    v_flex,
};
use gpui_kit::{prelude::FluentBuilder as _, *};
use plico::commit_feedback::{self, Failure as WriteFailure};
use plico::{
    commit_changes::File as CommitFile,
    commit_draft::{Amend, Draft},
    commit_inclusion::Identity as InclusionIdentity,
    commit_operation, commit_recovery,
    diff_target::{Chain, Target},
    file_tree,
    git::{Cancel, Repository},
    i18n::t,
    local_changes::{Model, Row},
};
mod options;
mod rollback;
mod status;
mod tree;
pub use rollback::{ExecuteRollback, RequestRollback};
actions!(
    local_review,
    [
        ShowDiff,
        ActivateRow,
        ToggleInclusion,
        TreeLeft,
        TreeRight,
        NextFile,
        PreviousFile,
        Refresh,
        Rollback,
        ToggleDirectory
    ]
);
pub struct OpenDiff(pub Target, pub Chain);
/// Explicit tree navigation, separate from refresh/draft notifications.
pub struct PreviewSelected;
pub struct Submit(pub bool, pub bool);
pub struct Changed {
    pub push: bool,
}
pub struct LocalView {
    ui_chinese: bool,
    repo: Repository,
    model: Model,
    focus: FocusHandle,
    scroll: UniformListScrollHandle,
    pub scope: Entity<crate::commit_scope::Scope>,
    draft: Draft,
    input: Entity<TextareaState>,
    head: Option<String>,
    recovery: bool,
    show_ignored: bool,
    preparing: bool,
    rolling_back: bool,
    rollback_scope: Option<(
        plico::git::Area,
        std::collections::HashSet<std::path::PathBuf>,
    )>,
    write_token: Option<Cancel>,
    write_task: Task<()>,
    amend_token: Cancel,
    amend_task: Task<()>,
    notice: Option<String>,
    write_error: Option<WriteFailure>,
    refresh: Entity<crate::changes_refresh::ChangesRefresh>,
    error: Option<String>,
}
impl EventEmitter<OpenDiff> for LocalView {}
impl EventEmitter<PreviewSelected> for LocalView {}
impl EventEmitter<Submit> for LocalView {}
impl EventEmitter<Changed> for LocalView {}
impl Drop for LocalView {
    fn drop(&mut self) {
        self.amend_token.cancel();
        if let Some(t) = &self.write_token {
            t.cancel();
        }
    }
}
impl LocalView {
    pub fn new(repo: Repository, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let refresh = cx.new(|_| crate::changes_refresh::ChangesRefresh::new(repo.clone()));
        Self::with_refresh(repo, refresh, window, cx)
    }
    fn with_refresh(
        repo: Repository,
        refresh: Entity<crate::changes_refresh::ChangesRefresh>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        crate::keymap::init(cx);
        let input = cx.new(|cx| TextareaState::new(window, cx).placeholder(t("Commit message")));
        cx.subscribe_in(&input, window, |s, _, event, _, cx| {
            if matches!(event, InputEvent::Change) {
                if let Err(error) = s.draft.edit(s.input.read(cx).value().to_string()) {
                    s.notice = Some(error);
                }
                cx.notify();
            }
        })
        .detach();
        cx.observe(&refresh, |_, _, cx| cx.notify()).detach();
        cx.subscribe(&refresh, |s, _, event, cx| {
            use crate::changes_refresh::Update;
            match event {
                Update::Started => s.error = None,
                Update::Loaded(snapshot, recovery, ignored) => {
                    s.scope.update(cx, |scope, cx| scope.replace(snapshot, cx));
                    s.model.replace(
                        snapshot
                            .files
                            .iter()
                            .map(CommitFile::change)
                            .chain(ignored.iter().filter(|_| s.show_ignored).cloned())
                            .collect(),
                    );
                    s.head = snapshot.head.clone();
                    s.recovery = *recovery;
                }
                Update::Failed(error) => s.error = Some(error.clone()),
            }
            cx.notify();
        })
        .detach();
        let scope = cx.new(|_| crate::commit_scope::Scope::default());
        cx.observe(&scope, |_, _, cx| cx.notify()).detach();
        let mut view = Self {
            ui_chinese: plico::i18n::is_chinese(),
            scope,
            draft: Draft::default(),
            input,
            head: None,
            recovery: false,
            show_ignored: false,
            preparing: false,
            rolling_back: false,
            rollback_scope: None,
            write_token: None,
            write_task: Task::ready(()),
            amend_token: Cancel::default(),
            amend_task: Task::ready(()),
            notice: None,
            write_error: None,
            repo,
            model: Model::default(),
            focus: cx.focus_handle(),
            scroll: UniformListScrollHandle::new(),
            refresh,
            error: None,
        };
        view.model
            .set_grouped(plico::layout_preferences::load_changes_option(
                &view.repo.path,
                plico::layout_preferences::ChangesOption::Directory,
            ));
        view.show_ignored = plico::layout_preferences::load_changes_option(
            &view.repo.path,
            plico::layout_preferences::ChangesOption::Ignored,
        );
        let ignored = view.show_ignored;
        view.refresh
            .update(cx, |q, cx| q.set_show_ignored(ignored, cx));
        view
    }
    pub fn focus_message(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.input.update(cx, |input, cx| input.focus(window, cx));
    }
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.write_token.is_none() {
            self.refresh.update(cx, |query, cx| query.request(cx));
        }
    }
    pub(crate) fn refresh_scope(
        &mut self,
        scope: plico::changes_scope::Scope,
        cx: &mut Context<Self>,
    ) {
        if self.write_token.is_none() {
            self.refresh
                .update(cx, |query, cx| query.request_scope(scope, cx));
        }
    }
    fn sync_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.draft.message().to_owned();
        self.input.update(cx, |s, cx| s.set_value(text, window, cx));
    }
    fn sync_amend_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Rebased focuses the message only when Amend actually replaces it.
        // In particular, an edit made while loading must keep its caret/selection.
        if self.input.read(cx).value().as_ref() == self.draft.message() {
            return;
        }
        let text = self.draft.message().to_owned();
        self.input.update(cx, |s, cx| {
            s.set_value(text, window, cx);
            s.focus(window, cx);
            s.select_all(window, cx);
        });
    }
    fn toggle_amend(&mut self, checked: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.write_token.is_some() {
            return;
        }
        self.amend_token.cancel();
        self.amend_token = Cancel::default();
        if !checked {
            self.draft.disable_amend();
            self.sync_amend_input(window, cx);
            cx.notify();
            return;
        }
        let Some(oid) = self.head.clone() else {
            return;
        };
        let Ok(ticket) = self.draft.enable_amend(&oid) else {
            return;
        };
        let repo = self.repo.clone();
        let token = self.amend_token.clone();
        self.amend_task = cx.spawn_in(window, async move |this, wx| {
            let worker_oid = oid.clone();
            let result = wx
                .background_spawn(async move {
                    plico::commit_draft::load_amend_message(&repo, &worker_oid, &token)
                })
                .await;
            let _ = wx.update(|window, cx| {
                let _ = this.update(cx, |s, cx| {
                    let result = if s.head.as_deref() == Some(oid.as_str()) {
                        result
                    } else {
                        Err("HEAD changed; reload Amend".into())
                    };
                    if s.draft.loaded(ticket, &oid, result) {
                        s.sync_amend_input(window, cx);
                        cx.notify();
                    }
                });
            });
        });
        cx.notify();
    }
    pub fn writing(&self) -> bool {
        self.preparing || self.write_token.is_some()
    }
    fn submit(&mut self, push: bool, recover: bool, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(Submit(push, recover));
    }
    pub fn submit_saved(
        &mut self,
        push: bool,
        recover: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.preparing || self.write_token.is_some() {
            return;
        }
        self.preparing = true;
        cx.notify();
        cx.spawn_in(window, async move |this, wx| {
            loop {
                let done = this
                    .update_in(wx, |s, w, cx| {
                        if s.refresh.read(cx).busy() {
                            return false;
                        }
                        s.preparing = false;
                        s.execute_submit(push, recover, w, cx);
                        cx.notify();
                        true
                    })
                    .unwrap_or(true);
                if done {
                    break;
                }
                wx.background_executor()
                    .timer(std::time::Duration::from_millis(25))
                    .await;
            }
        })
        .detach();
    }
    fn execute_submit(
        &mut self,
        push: bool,
        recover: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.refresh.read(cx).busy() || self.write_token.is_some() || self.error.is_some() {
            return;
        }
        if self.recovery != recover {
            return;
        }
        let request = if recover {
            None
        } else {
            if let Err(error) = self.draft.edit(self.input.read(cx).value().to_string()) {
                self.notice = Some(error);
                cx.notify();
                return;
            }
            if !self.draft.can_submit(self.scope.read(cx).inclusion.count()) {
                return;
            }
            let amend = matches!(self.draft.amend(), Amend::Ready(_));
            if let Amend::Ready(oid) = self.draft.amend() {
                if self.head.as_ref() != Some(oid) {
                    self.notice = Some(t("HEAD changed; reload Amend").into());
                    cx.notify();
                    return;
                }
            }
            match self
                .scope
                .read(cx)
                .inclusion
                .request(self.draft.message().to_owned(), amend)
            {
                Ok(r) => Some(r),
                Err(e) => {
                    self.notice = Some(e);
                    cx.notify();
                    return;
                }
            }
        };
        let partial = self
            .scope
            .read(cx)
            .partial
            .values()
            .filter(|f| f.selection.counts().0 > 0)
            .cloned()
            .collect::<Vec<_>>();
        let repo = self.repo.clone();
        let token = Cancel::default();
        self.write_token = Some(token.clone());
        self.write_error = None;
        self.notice = Some(
            t(if recover {
                "Restoring staged changes…"
            } else {
                "Committing…"
            })
            .into(),
        );
        self.write_task = cx.spawn_in(window, async move |this, wx| {
            let result = wx
                .background_spawn(async move {
                    let progress = plico::operation_process::Progress::default();
                    if recover {
                        return commit_recovery::restore(&repo, &token, &progress)
                            .map_err(WriteFailure::restore);
                    }
                    let report = commit_operation::execute_partial(
                        &repo,
                        &request.unwrap(),
                        &partial,
                        &token,
                        &progress,
                    )
                    .map_err(WriteFailure::commit)?;
                    commit_feedback::from_report(&report)
                })
                .await;
            let _ = wx.update(|window, cx| {
                let _ = this.update(cx, |s, cx| {
                    s.write_token = None;
                    let success = result.is_ok();
                    match result {
                        Ok(()) => {
                            s.notice = Some(
                                t(if recover {
                                    "Staged changes restored"
                                } else {
                                    "Committed"
                                })
                                .into(),
                            );
                            if !recover {
                                s.draft.committed();
                                s.scope.update(cx, |q, cx| {
                                    q.inclusion.clear();
                                    q.partial.clear();
                                    cx.notify();
                                });
                                s.sync_input(window, cx);
                            }
                        }
                        Err(e) => {
                            s.notice = None;
                            s.write_error = Some(e);
                        }
                    }
                    cx.emit(Changed {
                        push: success && push && !recover,
                    });
                    cx.notify();
                });
            });
        });
        cx.notify();
    }
    pub fn preview_loading(&self, cx: &App) -> bool {
        let refresh = self.refresh.read(cx);
        refresh.busy() && !refresh.loaded()
    }
    pub fn preview_revision(&self, cx: &App) -> u64 {
        self.refresh.read(cx).revision()
    }
    pub fn preview_change(&self, cx: &App) -> Option<&plico::git::Change> {
        if self.preview_loading(cx) || self.error.is_some() {
            return None;
        }
        self.model
            .files()
            .get(self.model.focused_file()?)
            .filter(|f| f.area != plico::git::Area::Ignored)
    }
    pub fn preview_target(&self, cx: &App) -> Option<(Target, Chain)> {
        let change = self.preview_change(cx)?.clone();
        let target = Target::new(self.repo.clone(), None, change).ok()?;
        let chain = Chain::new(&target, self.model.files()).ok()?;
        Some((target, chain))
    }
    pub fn select_target(&mut self, target: &Target, cx: &mut Context<Self>) {
        if target.identity().repository != self.repo.path || target.identity().revision.is_some() {
            return;
        }
        self.rollback_scope = Some((
            target.change().area,
            std::iter::once(target.change().path.clone()).collect(),
        ));
        if let Some(row) = self.model.reveal(target.change()) {
            self.scroll.scroll_to_item(row, ScrollStrategy::Nearest);
            cx.emit(PreviewSelected);
            cx.notify();
        }
    }
    fn show_diff(&mut self, cx: &mut Context<Self>) {
        if self.preview_loading(cx) || self.error.is_some() {
            return;
        }
        let Some(change) = self
            .model
            .focused_file()
            .and_then(|i| self.model.files().get(i))
            .filter(|f| f.area != plico::git::Area::Ignored)
            .cloned()
        else {
            return;
        };
        match Target::new(self.repo.clone(), None, change).and_then(|target| {
            Chain::new(&target, self.model.files()).map(|chain| OpenDiff(target, chain))
        }) {
            Ok(event) => cx.emit(event),
            Err(e) => {
                self.error = Some(e);
                cx.notify();
            }
        }
    }
}
fn icon(path: &'static str) -> Icon {
    Icon::default().path(path).size(px(16.))
}
impl Render for LocalView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let chinese = plico::i18n::is_chinese();
        if self.ui_chinese != chinese {
            self.ui_chinese = chinese;
            self.input.update(cx, |input, cx| {
                input.set_placeholder(t("Commit message"), window, cx)
            });
        }
        v_flex()
            .size_full()
            .rounded(px(10.))
            .overflow_hidden()
            .bg(rgb(crate::ui_theme::color(cx, 0x18191a, 0xffffff)))
            .child(self.changes_toolbar(cx))
            .when_some(self.error.clone(), |v, e| {
                v.child({
                    let owner = cx.entity().downgrade();
                    crate::error_ui::notice(
                        "commit-read-error",
                        "Could not load local changes",
                        e,
                        self.refresh.read(cx).busy(),
                        move |_, _, cx| {
                            let _ = owner.update(cx, |s, cx| s.refresh(cx));
                        },
                    )
                })
            })
            .child(self.changes_tree(window, cx))
            .child(
                v_flex()
                    .flex_shrink_0()
                    .p_3()
                    .gap_2()
                    .border_t_1()
                    .border_color(rgb(crate::ui_theme::color(cx, 0x2c2d30, 0xe9eaee)))
                    .child(
                        h_flex()
                            .min_w_0()
                            .flex_wrap()
                            .gap_2()
                            .child(
                                crate::ui_style::checkbox("commit-amend", cx)
                                    .max_w(relative(0.8))
                                    .flex_shrink_0()
                                    .label(t("Amend last commit"))
                                    .checked(!matches!(self.draft.amend(), Amend::Off))
                                    .disabled(
                                        self.write_token.is_some()
                                            || self.refresh.read(cx).busy()
                                            || self.head.is_none()
                                            || self.recovery,
                                    )
                                    .on_click(cx.listener(|s, checked: &bool, w, cx| {
                                        s.toggle_amend(*checked, w, cx)
                                    })),
                            )
                            .child(status::selection_status(
                                self.scope.read(cx).inclusion.summary(),
                                window,
                                cx,
                            )),
                    )
                    .when(matches!(self.draft.amend(), Amend::Loading(_)), |v| {
                        v.child(t("Loading commit message…"))
                    })
                    .when_some(
                        match self.draft.amend() {
                            Amend::Failed(e) => Some(e.clone()),
                            _ => None,
                        },
                        |v, e| {
                            v.child(
                                v_flex()
                                    .gap_1()
                                    .child(
                                        div()
                                            .text_size(rems(1.))
                                            .child(t("Could not load commit message")),
                                    )
                                    .child(
                                        h_flex()
                                            .gap_2()
                                            .child(
                                                Button::new("amend-message-retry")
                                                    .link()
                                                    .small()
                                                    .label(t("Retry"))
                                                    .on_click(cx.listener(|s, _, w, cx| {
                                                        s.toggle_amend(true, w, cx)
                                                    })),
                                            )
                                            .child(crate::error_ui::details_button(
                                                "amend-message-error",
                                                e,
                                            )),
                                    ),
                            )
                        },
                    )
                    .child(
                        Textarea::new(&self.input)
                            .h(px(200.))
                            .external_focus_ring(false)
                            .disabled(self.write_token.is_some())
                            .aria_label(t("Commit message")),
                    )
                    .when_some(self.notice.clone(), |v, text| {
                        v.child(
                            div()
                                .text_size(px(12.))
                                .max_h(px(72.))
                                .overflow_hidden()
                                .child(text),
                        )
                    })
                    .when_some(self.write_error.as_ref(), |v, e| {
                        v.child(
                            v_flex()
                                .gap_1()
                                .min_w_0()
                                .child(div().text_size(rems(1.)).child(t(e.summary)))
                                .child(
                                    h_flex()
                                        .gap_2()
                                        .child(crate::error_ui::details_button(
                                            "commit-write-error",
                                            format!("{}\n{}", t(e.summary), e.details),
                                        ))
                                        .child(
                                            Button::new("commit-error-dismiss")
                                                .link()
                                                .small()
                                                .label(t("Dismiss"))
                                                .on_click(cx.listener(|s, _, _, cx| {
                                                    s.write_error = None;
                                                    cx.notify();
                                                })),
                                        ),
                                ),
                        )
                    })
                    .when(self.recovery, |v| {
                        v.child(
                            Button::new("commit-recover")
                                .label(t("Restore staged changes"))
                                .disabled(
                                    self.write_token.is_some() || self.refresh.read(cx).busy(),
                                )
                                .on_click(cx.listener(|s, _, w, cx| s.submit(false, true, w, cx))),
                        )
                    })
                    .child(
                        h_flex()
                            .flex_wrap()
                            .gap_2()
                            .child(
                                Button::new("commit-submit")
                                    .primary()
                                    .label(t(if !matches!(self.draft.amend(), Amend::Off) {
                                        "Amend Commit"
                                    } else {
                                        "Commit"
                                    }))
                                    .disabled(
                                        self.refresh.read(cx).busy()
                                            || self.error.is_some()
                                            || self.recovery
                                            || self.write_token.is_some()
                                            || !self
                                                .draft
                                                .can_submit(self.scope.read(cx).inclusion.count()),
                                    )
                                    .on_click(
                                        cx.listener(|s, _, w, cx| s.submit(false, false, w, cx)),
                                    ),
                            )
                            .child(
                                Button::new("commit-push")
                                    .label(t(if !matches!(self.draft.amend(), Amend::Off) {
                                        "Amend Commit and Push…"
                                    } else {
                                        "Commit and Push…"
                                    }))
                                    .disabled(
                                        self.refresh.read(cx).busy()
                                            || self.error.is_some()
                                            || self.recovery
                                            || self.write_token.is_some()
                                            || !self
                                                .draft
                                                .can_submit(self.scope.read(cx).inclusion.count()),
                                    )
                                    .on_click(
                                        cx.listener(|s, _, w, cx| s.submit(true, false, w, cx)),
                                    ),
                            )
                            .when(self.write_token.is_some() && !self.rolling_back, |v| {
                                v.child(Button::new("commit-cancel").label(t("Cancel")).on_click(
                                    cx.listener(|s, _, _, cx| {
                                        if let Some(t) = &s.write_token {
                                            t.cancel();
                                        }
                                        cx.notify();
                                    }),
                                ))
                            }),
                    ),
            )
    }
}

#[cfg(all(test, feature = "desktop-tests"))]
mod refresh_tests {
    extern crate gpui_kit as gpui;
    use super::*;
    use core::prelude::v1::test;
    #[gpui::test]
    fn commit_tree_navigation_inclusion_and_open_are_separate(cx: &mut gpui::TestAppContext) {
        cx.update(gpui::component::init);
        let mut local = None;
        let opened = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let (_, cx) = cx.add_window_view(|window, cx| {
            let repo = Repository::new("unused");
            let query = cx.new(|_| crate::changes_refresh::ChangesRefresh::with_loader(
                repo.clone(),
                std::rc::Rc::new(|_, _, _, _, _, cx| cx.background_spawn(async move {
                    let files = [
                        "spring-core/src/main/java/org/springframework/core/env/PropertySource.java",
                        "spring-core/src/test/java/org/springframework/core/env/PropertySourceTests.java",
                    ].into_iter().map(|path| CommitFile::Tracked(plico::git::WorkingTreeChange {
                        path: path.into(), old_path: None, status: "M".into(),
                    })).collect();
                    Ok((plico::commit_changes::Snapshot {
                        head: Some("a".repeat(40)), files, review_versions: vec![],
                    }, false, vec![]))
                })),
            ));
            let view = cx.new(|cx| LocalView::with_refresh(repo, query, window, cx));
            let destinations = opened.clone();
            cx.subscribe(&view, move |_, _, event: &OpenDiff, _| {
                destinations.borrow_mut().push(event.0.identity().path.clone());
            }).detach();
            local = Some(view.clone());
            gpui::component::Root::new(view, window, cx)
        });
        let local = local.unwrap();
        cx.run_until_parked();
        cx.update(|w, cx| {
            local.update(cx, |s, cx| {
                s.model.set_grouped(false);
                s.focus_tree(w, cx);
                cx.notify();
            });
            w.draw(cx).clear(cx);
        });
        let state = |cx: &mut gpui::VisualTestContext| {
            local.read_with(cx, |s, cx| {
                (s.model.focused_row(), s.scope.read(cx).inclusion.count())
            })
        };
        assert_eq!(state(cx), (Some(0), 0));
        cx.simulate_keystrokes("down space down");
        assert_eq!(state(cx), (Some(2), 1));
        assert!(opened.borrow().is_empty());
        cx.simulate_keystrokes("enter");
        assert!(opened.borrow()[0].ends_with("PropertySourceTests.java"));
        cx.simulate_keystrokes("up ctrl-d");
        assert!(opened.borrow()[1].ends_with("PropertySource.java"));
        cx.simulate_keystrokes("left space");
        assert_eq!(state(cx), (Some(0), 2));
        cx.simulate_keystrokes("space enter");
        assert_eq!(state(cx), (Some(0), 0));
        assert_eq!(local.read_with(cx, |s, _| s.model.rows().len()), 1);
        cx.simulate_keystrokes("right right");
        assert_eq!(state(cx), (Some(1), 0));
        cx.update(|w, cx| local.update(cx, |s, cx| s.focus_message(w, cx)));
        cx.simulate_keystrokes("space enter down");
        assert_eq!(state(cx), (Some(1), 0));
        assert_eq!(opened.borrow().len(), 2);
    }

    #[gpui::test]
    fn refreshing_retains_tree_geometry_and_delivers_results(cx: &mut gpui::TestAppContext) {
        cx.update(gpui::component::init);
        let mut local = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let count = std::rc::Rc::new(std::cell::Cell::new(0));
            let query = cx.new(|_| {
                crate::changes_refresh::ChangesRefresh::with_loader(
                    Repository::new("unused"),
                    std::rc::Rc::new(move |_, _, _, _, _, cx| {
                        let n = count.get() + 1;
                        count.set(n);
                        let timer =
                            cx.background_executor()
                                .timer(std::time::Duration::from_millis(if n == 1 {
                                    100
                                } else {
                                    1000
                                }));
                        cx.background_spawn(async move {
                            timer.await;
                            Ok((
                                plico::commit_changes::Snapshot {
                                    head: Some(format!("head-{n}")),
                                    files: vec![CommitFile::Unversioned(plico::git::Change {
                                        path: format!("review-{n}.txt").into(),
                                        old_path: None,
                                        status: "?".into(),
                                        area: plico::git::Area::Untracked,
                                    })],
                                    review_versions: vec![],
                                },
                                false,
                                vec![],
                            ))
                        })
                    }),
                )
            });
            let view =
                cx.new(|cx| LocalView::with_refresh(Repository::new("unused"), query, window, cx));
            local = Some(view.clone());
            gpui::component::Root::new(view, window, cx)
        });
        let local = local.unwrap();
        cx.run_until_parked();
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(100));
        cx.run_until_parked();
        cx.update(|w, cx| w.draw(cx).clear(cx));
        let before = cx.debug_bounds("local-tree").unwrap();
        assert_eq!(
            local.read_with(cx, |s, _| s.head.clone()).as_deref(),
            Some("head-1")
        );
        cx.update(|_, cx| local.update(cx, |s, cx| s.refresh(cx)));
        cx.run_until_parked();
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(350));
        cx.run_until_parked();
        cx.update(|w, cx| w.draw(cx).clear(cx));
        assert_eq!(cx.debug_bounds("local-tree").unwrap(), before);
        assert!(local.read_with(cx, |s, cx| s.refresh.read(cx).feedback()));
        // Read-only entry points keep using the displayed snapshot while the
        // replacement is pending. This is the double-click/Enter dispatch path.
        let opened = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let captured = opened.clone();
        cx.update(|_, cx| {
            cx.subscribe(&local, move |_, event: &OpenDiff, _| {
                captured.borrow_mut().push(event.0.identity().path.clone());
            })
            .detach();
            local.update(cx, |s, cx| {
                s.model.select(0);
                assert!(!s.preview_loading(cx));
                assert_eq!(
                    s.preview_target(cx).unwrap().0.identity().path,
                    std::path::PathBuf::from("review-1.txt")
                );
                s.show_diff(cx);
            });
        });
        cx.run_until_parked();
        assert_eq!(
            &*opened.borrow(),
            &[std::path::PathBuf::from("review-1.txt")]
        );
        assert_eq!(
            local.read_with(cx, |s, _| s.head.clone()).as_deref(),
            Some("head-1")
        );
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(650));
        cx.run_until_parked();
        assert_eq!(
            local.read_with(cx, |s, _| s.head.clone()).as_deref(),
            Some("head-2")
        );
        assert_eq!(
            local.read_with(cx, |s, _| s.model.files()[0].path.clone()),
            std::path::PathBuf::from("review-2.txt")
        );
        assert!(!local.read_with(cx, |s, cx| s.refresh.read(cx).feedback()));
    }
}
