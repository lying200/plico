//! Shared working-tree documents. Source tabs and local diffs use the same
//! editor entity, save queue and disk baseline for a repository root and relative path.
mod external;
pub(crate) mod indentation;

use gpui_kit::component::input::{EditorState, InputEvent, RopeExt as _};
use gpui_kit::*;
use plico::i18n::t;
use plico::{file_document::Document, file_save, git::Cancel, project_files::Project};
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    path::{Path, PathBuf},
    rc::Rc,
    time::Duration,
};

#[derive(Clone, Default)]
pub struct Documents {
    entries: Rc<RefCell<BTreeMap<(PathBuf, PathBuf), WeakEntity<Editing>>>>,
    locked: Rc<Cell<bool>>,
    drafts: Rc<RefCell<BTreeMap<(PathBuf, PathBuf), Entity<Editing>>>>,
    saved_listener: Rc<RefCell<Option<Rc<dyn Fn(&mut App)>>>>,
}

/// Retains the documents participating in a save until the caller finishes its
/// operation. The document module alone decides whether errors block saving.
#[must_use]
pub struct SaveBatch(Vec<Entity<Editing>>);

pub enum SaveStatus {
    Saving,
    Ready,
    Blocked(Option<String>),
}

impl SaveBatch {
    pub fn status(&self, cx: &App) -> SaveStatus {
        if self.0.iter().any(|document| document.read(cx).saving()) {
            return SaveStatus::Saving;
        }
        let mut blocked = false;
        for document in &self.0 {
            let document = document.read(cx);
            if document.pending(cx) {
                blocked = true;
                if let Some(error) = &document.error {
                    return SaveStatus::Blocked(Some(error.clone()));
                }
            }
        }
        if blocked {
            SaveStatus::Blocked(None)
        } else {
            SaveStatus::Ready
        }
    }
}
impl Documents {
    pub fn on_saved(&self, listener: impl Fn(&mut App) + 'static) {
        *self.saved_listener.borrow_mut() = Some(Rc::new(listener));
    }
    pub fn locked(&self) -> bool {
        self.locked.get()
    }
    pub fn set_locked(&self, locked: bool, cx: &mut App) {
        if self.locked.replace(locked) == locked {
            return;
        }
        for document in self.all() {
            document
                .read(cx)
                .editor
                .clone()
                .update(cx, |editor, cx| editor.set_readonly(locked, cx));
        }
    }
    pub fn get(&self, root: &Path, path: &Path) -> Option<Entity<Editing>> {
        self.entries
            .borrow()
            .get(&(root.to_path_buf(), path.to_path_buf()))
            .and_then(WeakEntity::upgrade)
    }
    /// Called only after the project write gate has flushed pending edits and
    /// the filesystem rename succeeded. Retain the editor's selection and undo.
    pub(crate) fn relocate_saved(&self, root: &Path, old: &Path, new: &Path, cx: &mut App) {
        let key = (root.to_owned(), old.to_owned());
        let Some(editing) = self.get(root, old) else {
            return;
        };
        if editing.read(cx).pending(cx) {
            return;
        }
        self.entries.borrow_mut().remove(&key);
        self.drafts.borrow_mut().remove(&key);
        self.entries
            .borrow_mut()
            .insert((root.to_owned(), new.to_owned()), editing.downgrade());
        editing.update(cx, |s, cx| {
            s.idle = Task::ready(());
            s.external = Default::default();
            s.path = new.to_owned();
            s.reload_indentation(cx);
            cx.notify();
        });
    }
    /// Resolve on the UI thread after asynchronous IO, so a second surface
    /// cannot replace a live document with a stale disk snapshot.
    pub fn get_or_create(
        &self,
        root: PathBuf,
        path: PathBuf,
        document: Document,
        make_editor: impl FnOnce(&str, &mut App) -> Entity<EditorState>,
        cx: &mut App,
    ) -> Entity<Editing> {
        if let Some(existing) = self.get(&root, &path) {
            return existing;
        }
        let editor = make_editor(document.text(), cx);
        editor.update(cx, |state, cx| state.set_readonly(self.locked(), cx));
        let key = (root.clone(), path.clone());
        let editing = cx.new(|cx| Editing::new(root, path, document, editor, cx));
        {
            let mut entries = self.entries.borrow_mut();
            entries.retain(|_, weak| weak.upgrade().is_some());
            entries.insert(key, editing.downgrade());
        }
        let listener = Rc::downgrade(&self.saved_listener);
        cx.subscribe(&editing, move |_, _: &Saved, cx| {
            let callback = listener.upgrade().and_then(|slot| slot.borrow().clone());
            if let Some(callback) = callback {
                callback(cx);
            }
        })
        .detach();
        let listener = Rc::downgrade(&self.saved_listener);
        cx.subscribe(&editing, move |_, _: &Reloaded, cx| {
            let callback = listener.upgrade().and_then(|slot| slot.borrow().clone());
            if let Some(callback) = callback {
                callback(cx);
            }
        })
        .detach();
        let pending = Rc::downgrade(&self.drafts);
        cx.observe(&editing, move |document, cx| {
            let Some(pending) = pending.upgrade() else {
                return;
            };
            // A saved document can have moved since its editor was created.
            let state = document.read(cx);
            let key = (state.root.clone(), state.path.clone());
            if state.pending(cx) {
                pending.borrow_mut().insert(key, document);
            } else {
                pending.borrow_mut().remove(&key);
            }
        })
        .detach();
        editing
    }
    pub fn retain_pending(&self, document: &Entity<Editing>, cx: &App) {
        let state = document.read(cx);
        if state.pending(cx) {
            self.drafts
                .borrow_mut()
                .insert((state.root.clone(), state.path.clone()), document.clone());
        }
    }
    pub fn all(&self) -> Vec<Entity<Editing>> {
        self.entries
            .borrow()
            .values()
            .filter_map(WeakEntity::upgrade)
            .collect()
    }
    pub fn pending(&self, cx: &App) -> bool {
        self.all().iter().any(|d| d.read(cx).pending(cx))
    }
    pub fn save_all(&self, cx: &mut App) -> SaveBatch {
        let documents = self.all();
        for document in &documents {
            document.update(cx, |d, cx| d.save(cx));
        }
        SaveBatch(documents)
    }
}

pub struct Saved;
pub struct Reloaded;
pub struct Editing {
    pub editor: Entity<EditorState>,
    pub error: Option<String>,
    pub edited: bool,
    invalid_edit: bool,
    root: PathBuf,
    path: PathBuf,
    document: Document,
    idle: Task<()>,
    writing: Task<()>,
    reloading: bool,
    reading: Task<()>,
    indentation_task: Task<()>,
    external: external::Observation,
}
impl EventEmitter<Saved> for Editing {}
impl EventEmitter<Reloaded> for Editing {}
impl Editing {
    // A move can cross a configuration boundary. Keep the live buffer and
    // undo history, and discard the previous lookup on a second rename.
    fn reload_indentation(&mut self, cx: &mut Context<Self>) {
        let root = self.root.clone();
        let path = self.path.clone();
        self.indentation_task = cx.spawn(async move |this, cx| {
            let rules = cx
                .background_spawn(async move { indentation::Rules::read(&root, &path) })
                .await;
            let _ = this.update(cx, |s, cx| {
                let indent = rules.resolve(
                    s.document.text(),
                    crate::project_view::file_language(&s.path),
                );
                s.editor.update(cx, |editor, cx| {
                    editor.set_tab_size(indent.step, cx);
                    editor.set_display_tab_width(indent.width, cx);
                });
            });
        });
    }

    pub(crate) fn path_in(&self, root: &Path) -> Option<&Path> {
        (self.root == root).then_some(&self.path)
    }
    pub(crate) fn draft_path(&self, root: &Path, cx: &App) -> Option<&Path> {
        (self.root == root && self.pending(cx)).then_some(&self.path)
    }
    pub fn comparison_text(&self, cx: &App) -> String {
        self.document
            .comparison_text(&self.editor.read(cx).text().to_string())
    }

    pub fn new(
        root: PathBuf,
        path: PathBuf,
        document: Document,
        editor: Entity<EditorState>,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.subscribe(&editor, |s, editor, event: &InputEvent, cx| {
            if !matches!(event, InputEvent::Change) {
                return;
            }
            let text = editor.read(cx).text().to_string();
            match s.document.edit(text) {
                Ok(()) => {
                    if !s.external.conflict {
                        s.error = None;
                    }
                    s.invalid_edit = false;
                    s.edited = true;
                }
                Err(error) => {
                    s.invalid_edit = true;
                    s.error = Some(format!("{}: {error:?}", t("Could not save file")));
                    // The editor still owns the complete draft; never close it
                    // merely because the bounded document refused the new text.
                    s.edited = true;
                    cx.notify();
                    return;
                }
            }
            s.idle = cx.spawn(async move |this, cx| {
                cx.background_executor().timer(Duration::from_secs(2)).await;
                let _ = this.update(cx, |s, cx| s.save(cx));
            });
            cx.notify();
        })
        .detach();
        Self {
            editor,
            error: None,
            edited: false,
            invalid_edit: false,
            root,
            path,
            document,
            idle: Task::ready(()),
            writing: Task::ready(()),
            reloading: false,
            reading: Task::ready(()),
            indentation_task: Task::ready(()),
            external: Default::default(),
        }
    }
    pub fn pending(&self, cx: &App) -> bool {
        self.reloading || self.document.dirty() || self.document.saving()
            // Disk read errors are diagnostics, not unsaved edits. In particular,
            // an externally deleted clean file must not block closing or Git actions.
            || self.invalid_edit
            // IME preedit changes the editor before InputEvent::Change. Close
            // and repository switching must not mistake that draft for clean.
            || self.editor.read(cx).text() != self.document.text()
    }
    pub fn saving(&self) -> bool {
        self.reloading || self.document.saving()
    }
    /// Explicit, confirmed reload of the shared document, never a new registry entry.
    pub fn reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving() {
            return;
        }
        self.idle = Task::ready(());
        self.reloading = true;
        let expected = self.editor.read(cx).text().to_string();
        let root = self.root.clone();
        let path = self.path.clone();
        self.reading = cx.spawn_in(window, async move |this, wx| {
            let result = wx
                .background_spawn(async move {
                    Project::new(root)
                        .and_then(|p| p.read_bytes(&path, &Cancel::default()))
                        .map_err(|e| format!("{e:?}"))
                        .and_then(|bytes| Document::new(bytes).map_err(|e| format!("{e:?}")))
                })
                .await;
            let _ = this.update_in(wx, |s, window, cx| {
                s.finish_reload(&expected, result, window, cx)
            });
        });
        cx.notify();
    }
    fn finish_reload(
        &mut self,
        expected: &str,
        result: Result<Document, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.reloading = false;
        if self.editor.read(cx).text().to_string() != expected {
            self.error = Some(t("File changed while reloading. Your edits have been kept.").into());
            cx.notify();
            return;
        }
        let document = match result {
            Ok(document) => document,
            Err(error) => {
                self.error = Some(format!("{}: {error}", t("Could not reload file")));
                cx.notify();
                return;
            }
        };
        let text = document.text().to_owned();
        self.editor.update(cx, |editor, cx| {
            let selected = editor.selected_range();
            let start = editor.text().offset_to_position(selected.start);
            let end = editor.text().offset_to_position(selected.end);
            let reversed = editor.cursor() == selected.start && !selected.is_empty();
            let scroll = editor.scroll_offset();
            editor.set_value(text, window, cx);
            let start = editor.text().position_to_offset(&start);
            let end = editor.text().position_to_offset(&end);
            editor.set_selected_range_with_direction(start..end, reversed, cx);
            editor.set_scroll_offset(scroll, cx);
        });
        self.document = document;
        self.external.conflict = false;
        self.external.stamp = None;
        self.invalid_edit = false;
        self.error = None;
        cx.emit(Reloaded);
        cx.notify();
    }
    pub fn save(&mut self, cx: &mut Context<Self>) {
        self.idle = Task::ready(());
        if self.saving() || self.external.conflict {
            return;
        }
        // Re-read the editor, including a previously rejected oversized draft.
        if let Err(error) = self.document.edit(self.editor.read(cx).text().to_string()) {
            self.invalid_edit = true;
            self.error = Some(format!("{}: {error:?}", t("Could not save file")));
            cx.notify();
            return;
        }
        self.invalid_edit = false;
        self.error = None;
        let Ok(Some(request)) = self.document.begin_save() else {
            cx.notify();
            return;
        };
        let root = self.root.clone();
        let path = self.path.clone();
        self.writing = cx.spawn(async move |this, cx| {
            let (request, result) = cx.background_spawn(async move {
                let result = Project::new(root).map_err(file_save::Error::from)
                    .and_then(|project| file_save::save(&project, &path, &request, &Cancel::default()));
                (request, result)
            }).await;
            let _ = this.update(cx, |s, cx| {
                let succeeded = result.is_ok();
                s.document.finish_save(request, succeeded);
                let save_error = result.err().map(|error| match error {
                    file_save::Error::Conflict => t("File changed on disk. Your edits have been kept; reload or compare before saving.").into(),
                    file_save::Error::ReadOnly => t("File is read-only. Your edits have been kept.").into(),
                    error => format!("{}: {error:?}", t("Could not save file")),
                });
                if !s.invalid_edit { s.error = save_error; }
                if succeeded { cx.emit(Saved); }
                cx.notify();
                if succeeded && !s.invalid_edit && s.document.dirty() { s.save(cx); }
            });
        });
        cx.notify();
    }
}

#[cfg(all(test, feature = "desktop-tests"))]
mod reload_tests {
    extern crate gpui_kit as gpui;
    use super::{Document, Documents};
    use gpui::component::{Root, input::EditorState};
    use gpui::{AppContext as _, Context, IntoElement, Render, Window};
    struct Empty;
    impl Render for Empty {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            gpui::div()
        }
    }
    #[gpui::test]
    fn preedit_is_pending_and_retained_before_change_event(cx: &mut gpui::TestAppContext) {
        use gpui::EntityInputHandler as _;
        cx.update(gpui::component::init);
        let documents = Documents::default();
        let mut editing = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            editing = Some(documents.get_or_create(
                "fixture".into(),
                "a.txt".into(),
                Document::new(b"old".to_vec()).unwrap(),
                |text, cx| cx.new(|cx| EditorState::new(window, cx).default_value(text.to_owned())),
                cx,
            ));
            let empty = cx.new(|_| Empty);
            Root::new(empty, window, cx)
        });
        let editing = editing.unwrap();
        let editor = editing.read_with(cx, |s, _| s.editor.clone());
        cx.update(|_, cx| assert!(!documents.pending(cx)));
        cx.update(|window, cx| {
            editor.update(cx, |e, cx| {
                e.replace_and_mark_text_in_range(Some(0..0), "中", Some(1..1), window, cx)
            })
        });
        cx.update(|_, cx| {
            // The autosave model has not received a committed Change event.
            assert!(!editing.read(cx).document.dirty());
            assert!(documents.pending(cx));
            documents.retain_pending(&editing, cx);
        });
        drop(editing);
        cx.update(|_, cx| {
            assert!(
                documents
                    .get(
                        std::path::Path::new("fixture"),
                        std::path::Path::new("a.txt")
                    )
                    .is_some_and(|d| d.read(cx).pending(cx))
            )
        });
    }
    #[gpui::test]
    fn drafts_follow_a_renamed_document_even_after_reusing_the_old_path(
        cx: &mut gpui::TestAppContext,
    ) {
        use std::path::Path;
        cx.update(gpui::component::init);
        let documents = Documents::default();
        let mut docs = vec![];
        let (_, cx) = cx.add_window_view(|window, cx| {
            for _ in 0..2 {
                if !docs.is_empty() {
                    documents.relocate_saved(
                        Path::new("fixture"),
                        Path::new("a.txt"),
                        Path::new("b.txt"),
                        cx,
                    );
                }
                docs.push(documents.get_or_create(
                    "fixture".into(),
                    "a.txt".into(),
                    Document::new(b"plain".to_vec()).unwrap(),
                    |text, cx| {
                        cx.new(|cx| EditorState::new(window, cx).default_value(text.to_owned()))
                    },
                    cx,
                ));
            }
            Root::new(cx.new(|_| Empty), window, cx)
        });
        cx.update(|window, cx| {
            for (i, doc) in docs.iter().enumerate() {
                let editor = doc.read(cx).editor.clone();
                editor.update(cx, |e, cx| e.set_value(format!("draft-{i}"), window, cx));
                doc.update(cx, |_, cx| cx.notify());
            }
        });
        drop(docs);
        cx.update(|_, cx| {
            for (i, path) in ["b.txt", "a.txt"].iter().enumerate() {
                let doc = documents
                    .get(Path::new("fixture"), Path::new(path))
                    .unwrap();
                assert_eq!(
                    doc.read(cx).editor.read(cx).text().to_string(),
                    format!("draft-{i}")
                );
            }
        });
    }
    #[gpui::test]
    fn same_named_drafts_in_different_roots_remain_independent(cx: &mut gpui::TestAppContext) {
        cx.update(gpui::component::init);
        let documents = Documents::default();
        let (_, cx) = cx.add_window_view(|window, cx| {
            for root in ["first", "second"] {
                let document = documents.get_or_create(
                    root.into(),
                    "a.txt".into(),
                    Document::new(b"old".to_vec()).unwrap(),
                    |_, cx| {
                        cx.new(|cx| {
                            EditorState::new(window, cx).default_value(format!("{root}\0draft"))
                        })
                    },
                    cx,
                );
                documents.retain_pending(&document, cx);
            }
            Root::new(cx.new(|_| Empty), window, cx)
        });
        cx.update(|_, cx| {
            let first = documents
                .get(std::path::Path::new("first"), std::path::Path::new("a.txt"))
                .unwrap();
            let second = documents
                .get(
                    std::path::Path::new("second"),
                    std::path::Path::new("a.txt"),
                )
                .unwrap();
            assert_ne!(first.entity_id(), second.entity_id());
            assert_eq!(documents.all().len(), 2);
            for (root, document) in [("first", first), ("second", second)] {
                assert_eq!(
                    document.read(cx).editor.read(cx).text().to_string(),
                    format!("{root}\0draft")
                );
                let again = documents.get_or_create(
                    root.into(),
                    "a.txt".into(),
                    Document::new(b"stale".to_vec()).unwrap(),
                    |_, _| panic!("must reuse the same root's draft"),
                    cx,
                );
                assert_eq!(again.entity_id(), document.entity_id());
            }
        });
    }
    #[gpui::test]
    fn reload_keeps_shared_identity_and_rejects_late_results(cx: &mut gpui::TestAppContext) {
        cx.update(gpui::component::init);
        let documents = Documents::default();
        let mut editing = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let document = documents.get_or_create(
                "fixture".into(),
                "a.txt".into(),
                Document::new(b"old\n".to_vec()).unwrap(),
                |text, cx| cx.new(|cx| EditorState::new(window, cx).default_value(text.to_owned())),
                cx,
            );
            editing = Some(document);
            let empty = cx.new(|_| Empty);
            Root::new(empty, window, cx)
        });
        let editing = editing.unwrap();
        let shared = documents
            .get(
                std::path::Path::new("fixture"),
                std::path::Path::new("a.txt"),
            )
            .unwrap();
        let editor = editing.read_with(cx, |s, _| s.editor.clone());
        cx.update(|window, cx| {
            editing.update(cx, |s, cx| {
                s.reloading = true;
                s.finish_reload(
                    "old\n",
                    Ok(Document::new(b"\xef\xbb\xbfnew\r\n".to_vec()).unwrap()),
                    window,
                    cx,
                );
                assert!(!s.pending(cx));
                assert_eq!(s.editor.entity_id(), editor.entity_id());
                s.document.edit("updated\n".into()).unwrap();
                let snapshot = s.document.begin_save().unwrap().unwrap();
                assert_eq!(&*snapshot.expected, b"\xef\xbb\xbfnew\r\n");
                assert_eq!(&*snapshot.bytes, b"\xef\xbb\xbfupdated\r\n");
                s.document.finish_save(snapshot, false);
            })
        });
        assert_eq!(editing.entity_id(), shared.entity_id());
        shared.read_with(cx, |s, cx| {
            assert_eq!(s.editor.read(cx).text().to_string(), "new\n")
        });
        cx.update(|window, cx| {
            editing.update(cx, |s, cx| {
                s.editor
                    .update(cx, |e, cx| e.set_value("typed while reading", window, cx));
                s.reloading = true;
                s.finish_reload(
                    "new\n",
                    Ok(Document::new(b"late disk snapshot".to_vec()).unwrap()),
                    window,
                    cx,
                );
                assert!(s.error.is_some());
                assert!(s.pending(cx));
                assert!(!s.saving());
                assert_eq!(s.editor.read(cx).text().to_string(), "typed while reading");
                // Failed IO also keeps the draft and the existing shared editor.
                s.finish_reload("typed while reading", Err("read failed".into()), window, cx);
                assert_eq!(s.editor.read(cx).text().to_string(), "typed while reading");
                assert_eq!(s.editor.entity_id(), editor.entity_id());
            })
        });
    }
}
