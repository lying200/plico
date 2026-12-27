//! The tree emits intent. Review owns the save barrier and operation lifetime.
mod dialog;
#[cfg(all(test, feature = "desktop-tests"))]
mod indentation_tests;
#[cfg(all(test, feature = "desktop-tests"))]
mod tests;

use super::*;
use crate::project_view::{FileRequest, ProjectView};
use plico::{
    active_operation::{Kind, Phase},
    project_files::{
        Kind as ItemKind,
        operations::{Action as FileAction, Change, Prepared},
    },
};
use std::path::Path;

struct Submission {
    name: String,
    directory: PathBuf,
    open: bool,
}

impl Review {
    pub(super) fn subscribe_project_files(
        &self,
        view: &Entity<ProjectView>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.subscribe_in(view, w, |s, source, event: &FileRequest, w, cx| {
            if s.project_view.as_ref() != Some(source)
                || !s.project_visible
                || w.has_active_dialog(cx)
            {
                return;
            }
            let source = source.clone();
            let request = event.clone();
            s.with_saved_documents(w, cx, move |s, w, cx| {
                if s.project_view.as_ref() == Some(&source) && s.project_visible {
                    s.prepare_project_file(source, request, w, cx);
                }
            });
        })
        .detach();
    }

    fn prepare_project_file(
        &mut self,
        view: Entity<ProjectView>,
        request: FileRequest,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((id, cancel)) = self.begin_operation(Kind::ProjectFile, Phase::Preparing, cx)
        else {
            return;
        };
        let path = self.repo.path.clone();
        let source = request.source.clone();
        let action = request.action;
        self.operation_task = cx.spawn_in(w, async move |this, wx| {
            let result = wx
                .background_spawn(async move { Prepared::read(&path, source, action, &cancel) })
                .await;
            let _ = this.update_in(wx, |s, w, cx| {
                if s.finish_operation(id, cx) != Some(false)
                    || s.project_view.as_ref() != Some(&view)
                    || !s.project_visible
                    || w.has_active_dialog(cx)
                {
                    return;
                }
                match result {
                    Ok(prepared) => s.project_file_dialog(view, request, prepared, w, cx),
                    Err(error) => {
                        crate::error_ui::show_details(error, "File operation failed", w, cx)
                    }
                }
            });
        });
    }

    fn execute_project_file(
        &mut self,
        view: Entity<ProjectView>,
        request: FileRequest,
        prepared: Prepared,
        input: Submission,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.project_view.as_ref() != Some(&view) {
            return;
        }
        if let Some(marker) = &request.marker
            && !view.read(cx).matches_clipboard(marker, cx)
        {
            crate::error_ui::show_details(
                t("The clipboard changed. Copy or cut the item again.").into(),
                "File operation failed",
                w,
                cx,
            );
            return;
        }
        let Some((id, cancel)) = self.begin_operation(Kind::ProjectFile, Phase::Executing, cx)
        else {
            return;
        };
        self.status_message = Some(t("Updating project files…").into());
        let open = input.open;
        let root = self.repo.path.clone();
        self.operation_task = cx.spawn_in(w, async move |this, wx| {
            let result = wx
                .background_spawn(async move {
                    prepared.execute(&input.name, &input.directory, &cancel)
                })
                .await;
            let _ = this.update_in(wx, |s, w, cx| {
                let Some(cancelled) = s.finish_operation(id, cx) else {
                    return;
                };
                s.status_message = None;
                if s.repo.path != root || s.project_view.as_ref() != Some(&view) {
                    return;
                }
                match result {
                    Ok(change) => s.finish_project_change(&view, change, open, w, cx),
                    Err(error) => {
                        view.update(cx, |view, cx| view.refresh_external(cx));
                        if !cancelled || error != t("Cancelled") {
                            crate::error_ui::show_details(error, "File operation failed", w, cx);
                        }
                    }
                }
                cx.notify();
            });
        });
    }

    fn finish_project_change(
        &mut self,
        view: &Entity<ProjectView>,
        change: Change,
        open: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(old) = &change.removed {
            self.detach_old_paths(
                &old.path,
                change.added.as_ref().map(|e| e.path.as_path()),
                w,
                cx,
            );
        }
        let paths = change
            .added
            .iter()
            .chain(&change.removed)
            .map(|e| e.path.clone())
            .collect();
        // sync_worktree owns the one tree reload along with Changes and Diffs.
        view.update(cx, |v, _| v.prepare_refresh(&change));
        self.sync_worktree(
            plico::worktree_events::Batch {
                paths,
                ..Default::default()
            },
            true,
            w,
            cx,
        );
        if open
            && let Some(added) = change.added
            && added.kind == ItemKind::File
        {
            self.open_project_file(added.path, false, w, cx);
        }
    }

    fn detach_old_paths(
        &mut self,
        old: &Path,
        new: Option<&Path>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A working Diff still describes Git's old endpoints. Never retarget
        // historical snapshots or keep an editable endpoint on the old name.
        let root = project_identity(&self.repo.path);
        let affected = |tab: &DiffTab| {
            project_identity(&tab.target.identity().repository) == root
                && tab
                    .target
                    .working_tree_document()
                    .is_some_and(|path| path.starts_with(old))
        };
        let mut close: Vec<_> = self
            .tabs
            .iter()
            .filter(|t| affected(t.read(cx)))
            .map(|t| t.entity_id())
            .collect();
        if self
            .local_preview
            .as_ref()
            .is_some_and(|t| affected(t.read(cx)))
        {
            if let Some(preview) = self.local_preview.take() {
                preview.update(cx, |tab, cx| tab.deactivate(cx));
            }
        }
        let active = self.editor_tabs.active();
        for tab in &self.file_tabs {
            let file = tab.read(cx);
            if file.history || project_identity(file.root()) != root {
                continue;
            }
            let Ok(relative) = file.path.strip_prefix(old) else {
                continue;
            };
            if let Some(new) = new {
                let destination = if relative.as_os_str().is_empty() {
                    new.to_owned()
                } else {
                    new.join(relative)
                };
                tab.update(cx, |file, cx| {
                    file.relocate(destination, active == Some(tab.entity_id()), cx)
                });
            } else {
                close.push(tab.entity_id());
            }
        }
        if !close.is_empty() {
            self.close_editor_ids(close, None, w, cx);
        }
    }
}
