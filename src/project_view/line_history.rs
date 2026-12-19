//! Demand-driven current-line annotations. One owner per active source tab.
#[cfg(all(test, feature = "desktop-tests"))]
mod tests;
use super::*;
use plico::{
    line_history::{self, Attribution},
    project_log::CommitId,
};
use std::{sync::Arc, time::Duration};

pub struct ShowLineCommit(pub CommitId);
impl EventEmitter<ShowLineCommit> for FileTab {}

pub(super) struct Annotation {
    row: usize,
    composing: bool,
    _cursor: Subscription,
    token: Cancel,
    label: String,
    id: Option<CommitId>,
    _task: Task<()>,
}
impl Drop for Annotation {
    fn drop(&mut self) {
        self.token.cancel()
    }
}

impl FileTab {
    pub(super) fn toggle_line_history(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(viewer) = self.viewer.as_ref() else {
            return;
        };
        if self.line_history.take().is_none() {
            let cursor = cx.observe_in(viewer, window, |s, editor, w, cx| {
                let Some(state) = &mut s.line_history else {
                    return;
                };
                // Preedit can replace text without sending InputEvent::Change,
                // even if the cursor stays on the same line.
                let composing = editor.update(cx, |e, cx| e.marked_text_range(w, cx).is_some());
                if state.composing != composing
                    || state.row != editor.read(cx).cursor_position().line as usize
                {
                    state.composing = composing;
                    s.refresh_line_history(cx);
                }
            });
            self.line_history = Some(Annotation {
                row: 0,
                composing: false,
                _cursor: cursor,
                token: Cancel::default(),
                label: String::new(),
                id: None,
                _task: Task::ready(()),
            });
            self.refresh_line_history(cx);
        }
        cx.notify();
    }
    pub(crate) fn refresh_line_history(&mut self, cx: &mut Context<Self>) {
        let Some(state) = &mut self.line_history else {
            return;
        };
        let Some(editor) = self.viewer.as_ref() else {
            return;
        };
        let row = editor.read(cx).cursor_position().line as usize;
        state.token.cancel();
        state.token = Cancel::default();
        state.row = row;
        state.id = None;
        state.label = t("Loading…").into();
        cx.notify();
        let root = self.root.clone();
        let path = self.path.clone();
        let stop = state.token.clone();
        state._task = cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(250))
                .await;
            if stop.cancelled() {
                return;
            }
            let Ok(baseline) = this.update(cx, |s, cx| {
                let baseline = s.editing.as_ref()?.read(cx).saved_baseline(cx);
                if baseline.is_none() {
                    s.line_history.as_mut()?.label = t("Unsaved changes").into();
                    cx.notify();
                }
                baseline
            }) else {
                return;
            };
            let Some(baseline) = baseline else { return };
            let bytes = baseline.clone();
            let worker = stop.clone();
            let result = cx
                .background_spawn(async move {
                    line_history::lookup(&root, &path, &bytes, row, &worker)
                })
                .await;
            let _ = this.update(cx, |s, cx| {
                if stop.cancelled()
                    || s.viewer
                        .as_ref()
                        .is_none_or(|e| e.read(cx).cursor_position().line as usize != row)
                {
                    return;
                }
                let Some(state) = &mut s.line_history else {
                    return;
                };
                let saved = s
                    .editing
                    .as_ref()
                    .and_then(|e| e.read(cx).saved_baseline(cx));
                state.label = if saved.is_none_or(|bytes| !Arc::ptr_eq(&baseline, &bytes)) {
                    t("Unsaved changes").into()
                } else {
                    match result {
                        Ok(Attribution::Commit {
                            id,
                            author,
                            time,
                            summary,
                        }) => {
                            let date = chrono::DateTime::from_timestamp(time, 0)
                                .map(|dt| {
                                    dt.with_timezone(&chrono::Local)
                                        .format("%Y-%m-%d %H:%M")
                                        .to_string()
                                })
                                .unwrap_or_else(|| time.to_string());
                            let label =
                                format!("{author}   {date}   {}   {summary}", &id.hash[..8]);
                            state.id = Some(id);
                            label
                        }
                        Ok(Attribution::NoLine) => t("No line to annotate").into(),
                        Ok(Attribution::OutsideRepository) => t("File is outside Git").into(),
                        Ok(Attribution::Untracked) => t("Untracked").into(),
                        Ok(Attribution::Uncommitted) => t("Uncommitted changes").into(),
                        Ok(Attribution::Changed) => {
                            t("File or HEAD changed. Reload and try again.").into()
                        }
                        Err(e) => format!(
                            "{}: {}",
                            t("Git Blame unavailable"),
                            e.lines()
                                .next()
                                .unwrap_or_default()
                                .chars()
                                .take(320)
                                .collect::<String>()
                        ),
                    }
                };
                cx.notify();
            });
        });
    }
    pub(super) fn line_annotation(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let state = self.line_history.as_ref()?;
        let palette = crate::ui_theme::palette(cx);
        let label = div()
            .id("line-commit")
            .min_w_0()
            .truncate()
            .child(state.label.clone())
            .when_some(state.id.clone(), |v, id| {
                v.text_color(rgb(crate::ui_theme::color(cx, 0x6b9bfa, 0x2f65ca)))
                    .cursor_pointer()
                    .hover(|v| v.underline())
                    .on_click(cx.listener(move |s, _, _, cx| {
                        if s.dirty(cx) {
                            s.refresh_line_history(cx);
                        } else if s.line_history.as_ref().and_then(|a| a.id.as_ref()) == Some(&id) {
                            cx.emit(ShowLineCommit(id.clone()));
                        }
                    }))
            });
        Some(
            h_flex()
                .h(px(28.))
                .flex_shrink_0()
                .px_3()
                .gap_3()
                .bg(rgb(palette.panel))
                .text_sm()
                .text_color(rgb(palette.muted))
                .child(t("Line {n}").replace("{n}", &(state.row + 1).to_string()))
                .child(label)
                .child(div().flex_1())
                .child(
                    Button::new("close-line-annotation")
                        .ghost()
                        .small()
                        .icon(Icon::default().path("jb/close_dark.svg").size(px(14.)))
                        .tooltip(t("Close Annotations"))
                        .on_click(cx.listener(|s, _, w, cx| s.toggle_line_history(w, cx))),
                )
                .into_any_element(),
        )
    }
}
