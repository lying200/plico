//! The editor owns layout and preedit. Only visible source tabs retain blame.
mod gutter;
#[cfg(all(test, feature = "desktop-tests"))]
mod tests;
use super::*;
use plico::{
    line_history::{self, Revision, Rows, Snapshot},
    project_log::CommitId,
};
use std::{sync::Arc, time::Duration};

pub struct ShowLineCommit(pub CommitId);
pub struct ShowLineDiff(pub plico::diff_target::Target);
impl EventEmitter<ShowLineCommit> for FileTab {}
impl EventEmitter<ShowLineDiff> for FileTab {}

pub(super) struct Annotation {
    token: Cancel,
    mapping: Cancel,
    snapshot: Option<Arc<Snapshot>>,
    rows: Arc<Rows>,
    error: Option<String>,
    popup: Option<FocusHandle>,
    composing: bool,
    pending: bool,
    mapped_text: Option<gpui_kit::component::Rope>,
    _observer: Subscription,
    load: Task<()>,
    remap: Task<()>,
    diff: Task<()>,
    width: f32,
}
impl Drop for Annotation {
    fn drop(&mut self) {
        self.token.cancel();
        self.mapping.cancel();
    }
}
impl FileTab {
    pub(super) fn toggle_line_history(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.annotations_enabled = !self.annotations_enabled;
        if self.annotations_enabled {
            self.start_annotations(window, cx)
        } else {
            self.line_history = None
        }
        self.focus_viewer(window, cx);
        cx.notify()
    }
    pub(super) fn start_annotations(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = &self.viewer else { return };
        let composing = editor.update(cx, |e, cx| e.marked_text_range(window, cx).is_some());
        let observer = cx.observe_in(editor, window, |s, e, w, cx| {
            let Some(state) = &mut s.line_history else {
                return;
            };
            let marked = e.update(cx, |e, cx| e.marked_text_range(w, cx).is_some());
            if state.composing != marked || marked {
                state.composing = marked;
                s.remap_annotations(cx);
            }
        });
        self.line_history = Some(Annotation {
            token: Cancel::default(),
            mapping: Cancel::default(),
            snapshot: None,
            rows: Default::default(),
            error: None,
            popup: None,
            composing,
            pending: false,
            mapped_text: None,
            _observer: observer,
            load: Task::ready(()),
            remap: Task::ready(()),
            diff: Task::ready(()),
            width: 112.,
        });
        self.refresh_line_history(false, cx);
    }
    pub(crate) fn refresh_line_history(&mut self, reuse: bool, cx: &mut Context<Self>) {
        let Some(state) = &mut self.line_history else {
            return;
        };
        state.token.cancel();
        state.token = Cancel::default();
        let previous = reuse.then(|| state.snapshot.clone()).flatten();
        if previous.is_none() {
            state.mapping.cancel();
            state.error = None;
            state.rows = Default::default();
            state.snapshot = None;
            state.mapped_text = None;
        }
        let token = state.token.clone();
        let (root, path) = (self.root.clone(), self.path.clone());
        state.load = cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(90))
                .await;
            let worker = token.clone();
            let result = cx
                .background_spawn(async move {
                    line_history::revalidate(&root, &path, &worker, previous)
                })
                .await;
            let _ = this.update(cx, |s, cx| {
                if token.cancelled() {
                    return;
                }
                let Some(state) = &mut s.line_history else {
                    return;
                };
                match result {
                    Ok(map) => {
                        if state
                            .snapshot
                            .as_ref()
                            .is_some_and(|old| Arc::ptr_eq(old, &map))
                        {
                            return;
                        }
                        state.rows = Default::default();
                        state.snapshot = Some(map);
                        s.remap_annotations(cx);
                    }
                    Err(e) => {
                        state.mapping.cancel();
                        state.snapshot = None;
                        state.rows = Default::default();
                        state.mapped_text = None;
                        state.error = Some(match e.as_str() {
                            "Untracked" => t("Untracked").into(),
                            "Uncommitted changes" => t("Uncommitted changes").into(),
                            "File is outside Git" => t("File is outside Git").into(),
                            "Could not read project file" => {
                                t("Could not read project file").into()
                            }
                            "Annotation limit exceeded" => t("Annotation limit exceeded").into(),
                            _ => format!(
                                "{}: {}",
                                t("Git Blame unavailable"),
                                e.chars().take(240).collect::<String>()
                            ),
                        })
                    }
                }
                cx.notify();
            });
        });
        cx.notify();
    }
    pub(super) fn remap_annotations(&mut self, cx: &mut Context<Self>) {
        let (Some(editor), Some(state)) = (&self.viewer, &mut self.line_history) else {
            return;
        };
        let Some(map) = state.snapshot.clone() else {
            return;
        };
        state.mapping.cancel();
        state.mapping = Cancel::default();
        state.pending = true;
        let token = state.mapping.clone();
        let text = editor.read(cx).text().clone();
        let row = editor.read(cx).cursor_position().line as usize;
        let composing = state.composing;
        state.remap = cx.spawn(async move |this, cx| {
            let worker = token.clone();
            let result = cx
                .background_spawn(async move {
                    if worker.cancelled() {
                        return Err(String::new());
                    }
                    let mut rows = map.map(&text.to_string(), &worker)?;
                    if composing && let Some(slot) = rows.get_mut(row) {
                        *slot = None;
                    }
                    let width = rows
                        .iter()
                        .flatten()
                        .map(|r| {
                            r.author
                                .chars()
                                .take(24)
                                .map(|c| if c.is_ascii() { 7 } else { 13 })
                                .sum::<usize>()
                        })
                        .max()
                        .unwrap_or(34);
                    Ok((Arc::new(rows), width, text))
                })
                .await;
            let _ = this.update(cx, |s, cx| {
                if token.cancelled() {
                    return;
                }
                let Some(state) = &mut s.line_history else {
                    return;
                };
                state.pending = false;
                match result {
                    Ok((rows, width, text)) => {
                        state.mapped_text = Some(text);
                        state.rows = rows;
                        state.width = (78. + width as f32).clamp(112., 238.);
                        state.error = None;
                    }
                    Err(_) => {
                        state.mapped_text = None;
                        state.error = Some(t("Annotation limit exceeded").into());
                        state.rows = Default::default();
                    }
                }
                cx.notify()
            });
        });
    }
    fn show_annotation_diff(
        &mut self,
        row: usize,
        revision: Arc<Revision>,
        cx: &mut Context<Self>,
    ) {
        let Some(state) = &mut self.line_history else {
            return;
        };
        let Some(snapshot) = state.snapshot.as_ref() else {
            return;
        };
        let path = snapshot.path.clone();
        let token = state.token.clone();
        let id = revision.id.clone();
        state.diff = cx.spawn(async move |this, cx| {
            let worker = token.clone();
            let result = cx
                .background_spawn(async move { line_history::diff_target(&id, &path, &worker) })
                .await;
            let _ = this.update(cx, |s, cx| {
                if token.cancelled() {
                    return;
                }
                if !s.matches_annotation(row, &revision) {
                    return;
                }
                match result {
                    Ok(target) => cx.emit(ShowLineDiff(target)),
                    Err(error) => {
                        if let Some(state) = &mut s.line_history {
                            state.error = Some(match error.as_str() {
                                "File unavailable at the annotated revision" => {
                                    t("File unavailable at the annotated revision").into()
                                }
                                "Revision unavailable" => t("Revision unavailable").into(),
                                _ => error,
                            });
                            cx.notify()
                        }
                    }
                }
            });
        });
    }
}
