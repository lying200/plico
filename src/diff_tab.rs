use crate::diff_picker::FilePicker;
// A review tab owns its target and only retains a viewer while active.
use gpui_kit::component::{
    Disableable as _, Icon, IndexPath, Sizable as _,
    button::{Button, ButtonVariants as _},
    diff::{
        Diff, DiffChangeIndicator, DiffFile, DiffFileStatus, DiffHunkSeparator, DiffMode, DiffState,
    },
    h_flex,
    list::{List, ListState},
    popover::Popover,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use plico::i18n::{self, t};
use plico::{
    diff_target::{Chain, Target},
    git::{Area, Cancel},
    layout_preferences::{self, DiffAppearance, DiffPlace},
};

#[derive(Clone)]
pub struct StashOrigin {
    pub selector: String,
    pub group: &'static str,
}
pub struct FileChanged(pub Target);
impl EventEmitter<FileChanged> for DiffTab {}
pub type SourceCallback = std::rc::Rc<dyn Fn((Target, bool, usize), &mut Window, &mut App)>;
pub(crate) enum DefinitionSurface {
    Editor(Entity<crate::editable_diff::EditableDiff>),
    Viewer(Entity<DiffState>),
}
pub struct DiffTab {
    pub commit_scope: Option<Entity<crate::commit_scope::Scope>>,
    pub documents: crate::editing::Documents,
    editable: Option<Entity<crate::editable_diff::EditableDiff>>,
    retained_document: Option<Entity<crate::editing::Editing>>,
    pending_editable: Option<(
        plico::working_copy::Contents,
        crate::editing::indentation::Rules,
        (DiffFile, String),
    )>,
    pub source_callback: Option<SourceCallback>,
    modal_shortcuts: Option<&'static str>,
    embedded: bool,
    file_navigation: bool,
    split_ratio: f32,
    split_dragging: std::rc::Rc<std::cell::Cell<bool>>,
    navigation_boundary: Option<bool>,
    navigation_hint_task: Task<()>,
    pending_navigation: Option<bool>,
    source_available: bool,
    last_source_position: Option<(bool, usize)>,
    pending_history_position: Option<(bool, usize)>,
    unavailable: Option<&'static str>,
    pub snapshot_revision: u64,
    pub stash_origin: Option<StashOrigin>,
    pub target: Target,
    chain: Chain,
    picker: Option<Entity<ListState<FilePicker>>>,
    viewer: Option<Entity<DiffState>>,
    loading_focus: Option<FocusHandle>,
    token: Cancel,
    generation: u64,
    task: Task<()>,
    disk_task: Task<()>,
    disk_generation: u64,
    disk_refreshing: bool,
    disk_pending: bool,
    disk_error: Option<String>,
    loading: bool,
    preferred_mode: DiffMode,
    appearance: DiffAppearance,
    error: Option<String>,
    preference_error: Option<String>,
    equality_notice_hidden: bool,
}
impl Drop for DiffTab {
    fn drop(&mut self) {
        self.token.cancel();
    }
}
impl DiffTab {
    pub fn disk_changed(
        &mut self,
        batch: &plico::worktree_events::Batch,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.target.identity().area == Area::Commit
            || self.stash_origin.is_some()
            || self.viewer.is_none()
            || self.loading
            || self.documents.locked()
        {
            return;
        }
        let editable = self
            .editable
            .as_ref()
            .is_some_and(|v| v.read(cx).working.is_some());
        // Working text is refreshed through the shared document, never replaced here.
        if editable && !batch.baseline_changed() {
            return;
        }
        if !batch.baseline_changed() && !batch.affects(self.target.source_path()) {
            return;
        }
        if self.disk_refreshing {
            self.disk_pending = true;
            return;
        }
        self.disk_refreshing = true;
        self.disk_generation += 1;
        let ticket = self.disk_generation;
        let generation = self.generation;
        let target = self.target.clone();
        let token = self.token.clone();
        self.disk_task = cx.spawn_in(window, async move |this, wx| {
            let result = wx
                .background_spawn(async move {
                    if editable {
                        return plico::working_copy::read_base(&target, &token)
                            .map(|b| (Some(b), vec![]));
                    }
                    if let Some(contents) = target.read_contents(&token) {
                        let contents = contents?;
                        let (before, after) = target
                            .content_paths()
                            .ok_or("Missing comparison endpoints")?;
                        let before = before.map(|p| p.to_string_lossy());
                        let after = after.map(|p| p.to_string_lossy());
                        let file = DiffFile::from_sources(
                            before.as_deref().zip(contents.before.as_deref()),
                            after.as_deref().zip(contents.after.as_deref()),
                        )
                        .map_err(str::to_owned)?;
                        return Ok((None, vec![file]));
                    }
                    let text = target.read(&token)?;
                    let files = if target.change().area == Area::Untracked {
                        vec![DiffFile::added(target.change().label(), &text)]
                    } else {
                        DiffFile::parse(&text).map_err(|e| e.to_string())?
                    };
                    Ok((None, files))
                })
                .await;
            let _ = this.update_in(wx, |s, window, cx| {
                if s.generation != generation || s.disk_generation != ticket {
                    return;
                }
                s.disk_refreshing = false;
                if s.documents.locked() {
                    return;
                }
                s.disk_error = None;
                match result {
                    Ok((Some(base), _)) => {
                        if let Some(view) = &s.editable {
                            view.update(cx, |v, cx| v.update_baseline(base, window, cx));
                        }
                    }
                    Ok((None, files)) => {
                        if let Some(view) = &s.editable {
                            if let Some(file) = files.first() {
                                view.update(cx, |v, cx| v.update_snapshot(file, window, cx));
                            } else {
                                s.editable = None;
                            }
                        }
                        if let Some(view) = &s.viewer {
                            view.update(cx, |v, cx| v.set_files(files, cx));
                        }
                    }
                    Err(error) => {
                        s.disk_error = Some(format!("{}: {error}", t("Could not refresh diff")));
                    }
                }
                if std::mem::take(&mut s.disk_pending) {
                    s.disk_changed(
                        &plico::worktree_events::Batch {
                            all: true,
                            index: true,
                            ..Default::default()
                        },
                        window,
                        cx,
                    );
                }
                cx.notify();
            });
        });
    }
    pub fn new(target: Target, chain: Chain) -> Self {
        Self {
            commit_scope: None,
            disk_task: Task::ready(()),
            disk_generation: 0,
            disk_refreshing: false,
            disk_pending: false,
            disk_error: None,
            navigation_hint_task: Task::ready(()),
            navigation_boundary: None,
            pending_navigation: None,
            documents: Default::default(),
            editable: None,
            retained_document: None,
            pending_editable: None,
            source_callback: None,
            modal_shortcuts: None,
            embedded: false,
            file_navigation: true,
            split_ratio: 0.5,
            split_dragging: Default::default(),
            source_available: false,
            last_source_position: None,
            pending_history_position: None,
            unavailable: None,
            snapshot_revision: 0,
            stash_origin: None,
            target,
            chain,
            picker: None,
            viewer: None,
            loading_focus: None,
            token: Cancel::default(),
            generation: 0,
            task: Task::ready(()),
            loading: false,
            preferred_mode: DiffMode::Split,
            appearance: DiffAppearance::default(),
            error: None,
            preference_error: None,
            equality_notice_hidden: false,
        }
    }
    fn set_split_ratio(&mut self, ratio: f32, cx: &mut Context<Self>) {
        if self.split_ratio == ratio {
            return;
        }
        self.split_ratio = ratio;
        if let Some(editable) = &self.editable {
            editable.update(cx, |view, cx| {
                view.split_ratio = ratio;
                cx.notify();
            });
        }
        cx.notify();
    }
    pub fn preview(target: Target, chain: Chain) -> Self {
        let mut tab = Self::new(target, chain);
        tab.embedded = true;
        tab.file_navigation = false;
        tab
    }
    pub(crate) fn with_modal_shortcuts(mut self, scope: &'static str) -> Self {
        self.modal_shortcuts = Some(scope);
        self
    }

    pub fn with_file_navigation(mut self) -> Self {
        self.file_navigation = true;
        self
    }
    /// Update navigation order while retaining the loaded viewer and its reading position.
    pub fn set_navigation_chain(&mut self, chain: Chain, cx: &mut Context<Self>) {
        if let Some(chain) = chain.fork_for(&self.target) {
            self.chain = chain;
            self.picker = None;
            cx.notify();
        }
    }
    /// Follow the source tree without reloading an unchanged file or stealing focus.
    pub fn sync_source_selection(
        &mut self,
        selection: Option<(Target, Chain)>,
        active: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((target, chain)) = selection else {
            if self.unavailable.is_none() {
                self.invalidate_preview("Select a file to view its diff", cx);
            }
            return;
        };
        if self.unavailable.is_none() && self.target.identity() == target.identity() {
            self.set_navigation_chain(chain, cx);
            return;
        }
        self.replace_target(target, chain, cx);
        if active {
            self.activate_with_focus(false, window, cx);
        }
        cx.notify();
    }
    pub fn replace_target(&mut self, target: Target, chain: Chain, cx: &mut Context<Self>) {
        self.deactivate(cx);
        if self.target.identity().path != target.identity().path {
            self.retained_document = None;
        }
        self.target = target;
        self.chain = chain;
        self.unavailable = None;
    }
    pub fn invalidate_preview(&mut self, message: &'static str, cx: &mut Context<Self>) {
        self.deactivate(cx);
        self.unavailable = Some(message);
        cx.notify();
    }
    pub fn caption(&self) -> String {
        let name = self
            .target
            .change()
            .path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy();
        match &self.stash_origin {
            Some(origin) => format!("{} · {}: {}", origin.selector, t(origin.group), name),
            None if self.commit_scope.is_some() => format!("{} {name}", t("Commit:")),
            None => i18n::message(i18n::Message::RepositoryDiff(&name)),
        }
    }
    pub fn fork_chain(&self, target: &Target) -> Option<Chain> {
        self.chain.fork_for(target)
    }
    /// History reopens this very tab, including its existing index. Sharing a
    /// live file list with a different target via fork_for remains forbidden.
    pub(crate) fn navigation_chain(&self) -> Chain {
        self.chain.clone()
    }
    pub fn deactivate(&mut self, cx: &mut Context<Self>) {
        self.disk_task = Task::ready(());
        self.disk_refreshing = false;
        self.disk_pending = false;
        self.disk_error = None;
        self.split_dragging.set(false);
        if let Some(view) = self.editable.take() {
            view.update(cx, |v, cx| v.deactivate(cx));
            if let Some(document) = view.read(cx).working.clone() {
                document.update(cx, |d, cx| d.save(cx));
                self.documents.retain_pending(&document, cx);
                if document.read(cx).edited {
                    self.retained_document = Some(document);
                }
            }
        }
        self.pending_editable = None;
        self.clear_navigation_hint(cx);
        self.pending_navigation = None;
        self.token.cancel();
        self.generation += 1;
        self.task = Task::ready(());
        self.picker = None;
        self.viewer = None;
        self.last_source_position = None;
        self.pending_history_position = None;
        self.loading = false;
        cx.notify();
    }
    pub fn activate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.activate_with_focus(true, window, cx);
    }
    pub fn activate_with_focus(
        &mut self,
        focus: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.deactivate(cx);
        if self.unavailable.is_some() {
            return;
        }
        self.preferred_mode = if layout_preferences::load_diff_unified(self.place()) {
            DiffMode::Unified
        } else {
            DiffMode::Split
        };
        self.appearance = layout_preferences::load_diff_appearance(self.place());
        self.pending_navigation = Some(true);
        self.token = Cancel::default();
        self.loading = true;
        self.equality_notice_hidden = false;
        self.error = None;
        self.source_available = false;
        let viewer = cx.new(|cx| {
            DiffState::new([], cx)
                .with_mode(DiffMode::Split)
                .with_context_lines(None)
                .with_inline_unit(crate::diff_settings::inline_unit(self.appearance.emphasis))
        });
        // A DiffState is not mounted while the loading placeholder is visible.
        // Keep focus on the stable tab container until its editor exists.
        let loading_focus = self.loading_focus.get_or_insert_with(|| cx.focus_handle());
        if focus && !self.embedded {
            loading_focus.focus(window, cx);
        }
        cx.observe(&viewer, |_, _, cx| cx.notify()).detach();
        cx.subscribe(
            &viewer,
            |s, _, event: &gpui_kit::component::diff::DiffEvent, cx| {
                if let gpui_kit::component::diff::DiffEvent::SelectionChanged(Some(range)) = event {
                    s.last_source_position = Some((
                        range.end_side() == gpui_kit::component::diff::DiffSide::Original,
                        range.end().saturating_sub(1),
                    ));
                    cx.notify();
                }
            },
        )
        .detach();
        self.viewer = Some(viewer);
        let editable = self.stash_origin.is_none() && self.target.working_tree_document().is_some();
        let target = self.target.clone();
        let token = self.token.clone();
        let generation = self.generation;
        self.task = cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    if editable
                        && let Some(contents) = plico::working_copy::read_for_diff(&target, &token)?
                    {
                        let path = target.source_path().to_string_lossy();
                        let working_text =
                            contents.working.comparison_text(contents.working.text());
                        let left_working = target
                            .identity()
                            .working_comparison
                            .as_ref()
                            .is_some_and(|c| {
                                matches!(
                                    c.before,
                                    Some(plico::working_comparison::Endpoint::WorkingTree { .. })
                                )
                            });
                        let (before, after) = if left_working {
                            (working_text.as_str(), contents.original.as_str())
                        } else {
                            (contents.original.as_str(), working_text.as_str())
                        };
                        let file = DiffFile::from_editor_sources(
                            Some((&path, before)),
                            Some((&path, after)),
                        )
                        .map_err(str::to_owned)?;
                        let rules = crate::editing::indentation::Rules::read(
                            &target.identity().repository,
                            target.source_path(),
                        );
                        return Ok((
                            vec![file.clone()],
                            true,
                            Some((contents, rules, (file, working_text))),
                        ));
                    }
                    let source_available = std::fs::symlink_metadata(
                        target.identity().repository.join(target.source_path()),
                    )
                    .is_ok_and(|m| m.file_type().is_file());
                    if let Some(contents) = target.read_contents(&token) {
                        let contents = contents?;
                        let (before_path, after_path) = target
                            .content_paths()
                            .ok_or("Missing comparison endpoints")?;
                        let before_path = before_path.map(|p| p.to_string_lossy().into_owned());
                        let after_path = after_path.map(|p| p.to_string_lossy().into_owned());
                        let file = DiffFile::from_sources(
                            before_path.as_deref().zip(contents.before.as_deref()),
                            after_path.as_deref().zip(contents.after.as_deref()),
                        )
                        .map_err(str::to_owned)?;
                        if token.cancelled() {
                            return Err("Cancelled".to_owned());
                        }
                        return Ok((vec![file], source_available, None));
                    }
                    let text = target.read(&token)?;
                    if token.cancelled() {
                        return Err("Cancelled".to_owned());
                    }
                    let files = if target.change().area == Area::Untracked {
                        vec![DiffFile::added(target.change().label(), &text)]
                    } else {
                        DiffFile::parse(&text).map_err(|e| e.to_string())?
                    };
                    Ok((files, source_available, None))
                })
                .await;
            let _ = this.update(cx, |s, cx| {
                if s.generation != generation {
                    return;
                }
                s.loading = false;
                match result {
                    Ok((files, available, editable)) => {
                        s.pending_editable = editable;
                        s.source_available = available && !files.iter().any(DiffFile::is_binary);
                        if let Some(viewer) = &s.viewer {
                            viewer.update(cx, |v, cx| {
                                let single_side = files.len() == 1
                                    && matches!(
                                        files[0].status(),
                                        DiffFileStatus::Added | DiffFileStatus::Deleted
                                    );
                                v.set_mode(
                                    if single_side {
                                        DiffMode::Unified
                                    } else {
                                        s.preferred_mode
                                    },
                                    cx,
                                );
                                v.set_files(files, cx);
                            });
                        }
                    }
                    Err(error) => {
                        s.viewer = None;
                        s.error = Some(error);
                    }
                }
                cx.notify();
            });
        });
    }
    pub fn choose_file(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.unavailable.is_some() {
            return;
        }
        if let Some(target) = self.chain.select(index) {
            self.deactivate(cx);
            self.retained_document = None;
            self.target = target;
            cx.emit(FileChanged(self.target.clone()));
            self.activate(window, cx);
            self.focus_viewer(window, cx);
        }
    }
    pub fn dismiss_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.picker = None;
        self.focus_viewer(window, cx);
        cx.notify();
    }
    pub fn focus_viewer(&self, window: &mut Window, cx: &mut Context<Self>) {
        if self.loading {
            if let Some(focus) = &self.loading_focus {
                focus.focus(window, cx);
            }
            return;
        }
        if self.editable.is_some() {
            if let Some(editable) = &self.editable {
                editable.update(cx, |v, cx| v.focus(window, cx));
                return;
            }
        }
        if let Some(viewer) = &self.viewer {
            viewer.read(cx).focus_handle(cx).focus(window, cx);
        }
    }
    fn open_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.unavailable.is_some() {
            return;
        }
        let delegate = FilePicker::new(self.chain.clone(), cx.entity().downgrade());
        let selected = delegate.initial_row();
        let picker = cx.new(|cx| {
            let mut state = ListState::new(delegate, window, cx).searchable(true);
            state.set_selected_index(
                selected.map(|row| IndexPath::default().row(row)),
                window,
                cx,
            );
            state
        });
        picker.update(cx, |list, cx| list.focus(window, cx));
        self.picker = Some(picker);
        cx.notify();
    }
    pub fn move_file(&mut self, next: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.unavailable.is_some() {
            return;
        }
        if let Some(target) = self.chain.step(next) {
            self.deactivate(cx);
            self.retained_document = None;
            self.target = target;
            cx.emit(FileChanged(self.target.clone()));
            self.activate(window, cx);
            self.focus_viewer(window, cx);
        }
    }
    fn place(&self) -> DiffPlace {
        if self.target.change().area == Area::Commit {
            DiffPlace::Log
        } else {
            DiffPlace::Changes
        }
    }
    fn set_view_mode(&mut self, mode: DiffMode, cx: &mut Context<Self>) {
        self.split_dragging.set(false);
        if let Err(error) =
            layout_preferences::save_diff_unified(self.place(), mode == DiffMode::Unified)
        {
            self.preference_error = Some(format!("{}: {error}", t("Cannot save Diff view")));
            cx.notify();
            return;
        }
        self.preference_error = None;
        self.preferred_mode = mode;
        if let Some(viewer) = &self.viewer {
            viewer.update(cx, |v, cx| {
                // Rebased uses the same oneside viewer for additions/deletions in both tools.
                let single_side = v.files().len() == 1
                    && matches!(
                        v.files()[0].status(),
                        DiffFileStatus::Added | DiffFileStatus::Deleted
                    );
                v.set_mode(if single_side { DiffMode::Unified } else { mode }, cx);
            });
        }
        cx.notify();
    }
    fn set_appearance(&mut self, value: DiffAppearance, cx: &mut Context<Self>) {
        if let Err(error) = layout_preferences::save_diff_appearance(self.place(), value) {
            self.preference_error = Some(format!("{}: {error}", t("Cannot save Diff settings")));
            cx.notify();
            return;
        }
        self.preference_error = None;
        self.appearance = value;
        if let Some(viewer) = &self.viewer {
            viewer.update(cx, |v, cx| {
                v.set_inline_unit(crate::diff_settings::inline_unit(value.emphasis), cx)
            });
        }
        cx.notify();
    }
    fn settings_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let owner = cx.entity().downgrade();
        crate::diff_settings::appearance_button(self.appearance, move |value, cx| {
            let _ = owner.update(cx, |s, cx| s.set_appearance(value, cx));
        })
    }
    fn open_source(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let (Some(callback), Some(request)) =
            (self.source_callback.clone(), self.source_request(cx))
        {
            // The owner may deactivate this DiffTab while opening Source. Finish
            // the toolbar's entity update before calling back into that owner.
            window.defer(cx, move |window, cx| callback(request, window, cx));
        }
    }
    pub fn source_request(&self, cx: &App) -> Option<(Target, bool, usize)> {
        if self.loading
            || self.error.is_some()
            || self.unavailable.is_some()
            || !self.source_available
        {
            return None;
        }
        let (original, line) = self.navigation_position(cx);
        Some((self.target.clone(), original, line))
    }
    pub(crate) fn definition_surface(&self) -> Option<DefinitionSurface> {
        if self.loading
            || self.error.is_some()
            || self.unavailable.is_some()
            || self.stash_origin.is_some()
        {
            return None;
        }
        self.editable
            .clone()
            .map(DefinitionSurface::Editor)
            .or_else(|| self.viewer.clone().map(DefinitionSurface::Viewer))
    }
    pub fn navigation_position(&self, cx: &App) -> (bool, usize) {
        if let Some(position) = self.pending_history_position {
            return position;
        }
        if let Some(editable) = &self.editable {
            return editable.read(cx).source_position(cx);
        }
        let Some(viewer) = self.viewer.as_ref().map(|viewer| viewer.read(cx)) else {
            return (self.target.change().status.starts_with('D'), 0);
        };
        let selected = viewer.selected_lines();
        // Toolbar pointer focus clears the visual selection before click.
        // Navigation still uses the last explicit source position.
        viewer
            .source_position()
            .map(|p| {
                (
                    p.side() == gpui_kit::component::diff::DiffSide::Original,
                    p.line().saturating_sub(1),
                )
            })
            .or_else(|| {
                selected.map(|r| {
                    (
                        r.end_side() == gpui_kit::component::diff::DiffSide::Original,
                        r.end().saturating_sub(1),
                    )
                })
            })
            .or(self.last_source_position)
            .unwrap_or((self.target.change().status.starts_with('D'), 0))
    }
    pub fn restore_navigation_position(
        &mut self,
        original: bool,
        line: usize,
        cx: &mut Context<Self>,
    ) {
        self.pending_navigation = None;
        self.pending_history_position = Some((original, line));
        cx.notify();
    }
    fn clear_navigation_hint(&mut self, cx: &mut Context<Self>) {
        self.navigation_hint_task = Task::ready(());
        if self.navigation_boundary.take().is_some() {
            cx.notify();
        }
    }
    fn show_navigation_hint(&mut self, next: bool, cx: &mut Context<Self>) {
        self.navigation_boundary = Some(next);
        self.navigation_hint_task = cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_secs(5))
                .await;
            let _ = this.update(cx, |s, cx| {
                s.navigation_boundary = None;
                cx.notify();
            });
        });
    }
    pub fn navigate(&mut self, next: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.loading || self.error.is_some() || self.unavailable.is_some() {
            return;
        }
        let moved = if let Some(editable) = &self.editable {
            editable.update(cx, |v, cx| v.try_navigate(next, window, cx))
        } else if let Some(viewer) = &self.viewer {
            viewer.update(cx, |v, cx| v.try_move_change(next, cx))
        } else {
            false
        };
        if moved {
            self.navigation_boundary = None;
            cx.notify();
            return;
        }
        let has_file = if next {
            self.chain.index() + 1 < self.chain.len()
        } else {
            self.chain.index() > 0
        };
        if !has_file {
            self.navigation_boundary = None;
            cx.notify();
            return;
        }
        if self.navigation_boundary == Some(next) {
            self.move_file(next, window, cx);
            self.pending_navigation = Some(next);
        } else {
            self.show_navigation_hint(next, cx);
        }
        cx.notify();
    }
}
impl Render for DiffTab {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut initial = None;
        if let Some((contents, rules, comparison)) = self.pending_editable.take() {
            initial = Some(comparison);
            let editable = cx.new(|cx| {
                crate::editable_diff::EditableDiff::new(
                    &self.target,
                    contents,
                    rules,
                    self.documents.clone(),
                    window,
                    cx,
                )
            });
            if self.target.identity().area == Area::WorkingTree
                && self.target.identity().working_comparison.is_none()
                && self.target.identity().old_path.is_none()
                && self.target.change().status.starts_with('M')
            {
                if let Some(scope) = &self.commit_scope {
                    let id = plico::commit_inclusion::Identity::of(
                        &plico::commit_changes::File::from_change(self.target.change())
                            .expect("working tree change"),
                    );
                    editable.update(cx, |e, cx| e.set_commit_scope(scope.clone(), id, cx));
                }
            }
            cx.subscribe(
                &editable,
                |s, _, event: &crate::editable_diff::Compared, cx| {
                    s.equality_notice_hidden = false;
                    if let Some(viewer) = &s.viewer {
                        viewer.update(cx, |v, cx| v.set_files(vec![event.0.clone()], cx));
                    }
                    cx.notify();
                },
            )
            .detach();
            cx.observe(&editable, |_, _, cx| cx.notify()).detach();
            self.editable = Some(editable);
        }
        // Unified/one-sided/three-way comparisons keep the specialized viewer.
        // Ordinary historical split Diff uses two independent read-only editors.
        if self.preferred_mode != DiffMode::Split
            && self
                .editable
                .as_ref()
                .is_some_and(|v| v.read(cx).working.is_none())
        {
            self.editable.take();
        }
        if self.editable.is_none() && !self.loading && self.preferred_mode == DiffMode::Split {
            let file = self
                .viewer
                .as_ref()
                .filter(|v| !v.read(cx).is_three_way())
                .and_then(|v| v.read(cx).files().first())
                .filter(|f| !matches!(f.status(), DiffFileStatus::Added | DiffFileStatus::Deleted))
                .filter(|f| {
                    !f.source(gpui_kit::component::diff::DiffSide::Original)
                        .is_empty()
                        || !f
                            .source(gpui_kit::component::diff::DiffSide::Modified)
                            .is_empty()
                })
                .cloned();
            if let Some(file) = file {
                let focus = self
                    .viewer
                    .as_ref()
                    .is_some_and(|v| v.read(cx).focus_handle(cx).is_focused(window));
                let surface = cx.new(|cx| {
                    crate::editable_diff::EditableDiff::snapshot(
                        &file,
                        &self.target.identity().path,
                        window,
                        cx,
                    )
                });
                if focus {
                    surface.update(cx, |v, cx| v.focus(window, cx));
                }
                self.editable = Some(surface);
            }
        }
        if let Some(editable) = &self.editable {
            editable.update(cx, |v, cx| {
                v.appearance(self.appearance, initial, window, cx);
                v.set_unified(self.preferred_mode == DiffMode::Unified, window, cx);
            });
        }
        // The editable unified projection is built by Compared after the file loads.
        // Keep focus on the tab and retain Back's position until that editor exists.
        let navigation_ready = !self.loading
            && (self.pending_history_position.is_none()
                || self
                    .editable
                    .as_ref()
                    .is_none_or(|view| view.read(cx).navigation_ready()));
        if navigation_ready {
            if let Some(first) = self.pending_navigation {
                let focused = window.focused(cx);
                if let Some(editable) = &self.editable {
                    if editable.update(cx, |v, cx| v.navigate_edge(first, window, cx)) {
                        self.pending_navigation = None;
                    }
                } else if let Some(viewer) = &self.viewer {
                    viewer.update(cx, |v, cx| v.move_to_edge_change(first, cx));
                    self.pending_navigation = None;
                }
                if let Some(focused) = focused {
                    focused.focus(window, cx);
                }
            }
        }
        if navigation_ready
            && self
                .loading_focus
                .as_ref()
                .is_some_and(|focus| focus.is_focused(window))
        {
            self.focus_viewer(window, cx);
        }
        if navigation_ready {
            if let Some((original, line)) = self.pending_history_position.take() {
                if let Some(editable) = &self.editable {
                    editable.update(cx, |v, cx| {
                        v.restore_navigation_position(original, line, window, cx)
                    });
                } else if let Some(viewer) = &self.viewer {
                    viewer.update(cx, |v, cx| {
                        use gpui_kit::component::diff::{
                            DiffLinePosition, DiffLineRange, DiffSide,
                        };
                        if let Some(path) = v.files().first().map(|f| f.path().clone()) {
                            let side = if original {
                                DiffSide::Original
                            } else {
                                DiffSide::Modified
                            };
                            v.set_selected_lines(
                                Some(DiffLineRange::new(path.clone(), side, line + 1, line + 1)),
                                cx,
                            );
                            v.scroll_to_line(DiffLinePosition::new(path, side, line + 1), cx);
                        }
                    });
                }
            }
        }
        let id = self.target.identity();
        let short = |r: &str| r[..8.min(r.len())].to_owned();
        let (before, after) = if let Some(endpoints) = &id.working_comparison {
            let title = |e: &plico::working_comparison::Endpoint| match e {
                plico::working_comparison::Endpoint::Revision { commit, .. } => short(commit),
                plico::working_comparison::Endpoint::WorkingTree { .. } => {
                    t("Working tree").to_owned()
                }
            };
            (
                endpoints.before.as_ref().map(title).unwrap_or_default(),
                endpoints.after.as_ref().map(title).unwrap_or_default(),
            )
        } else if let Some(endpoints) = &id.combined {
            (
                endpoints
                    .before
                    .as_ref()
                    .map(|r| short(&r.revision))
                    .unwrap_or_default(),
                endpoints
                    .after
                    .as_ref()
                    .map(|r| short(&r.revision))
                    .unwrap_or_default(),
            )
        } else {
            match id.area {
                Area::Commit => (
                    id.parents
                        .first()
                        .map(|p| {
                            if id.parents.len() > 1 {
                                format!("{} {}", t("First parent"), short(p))
                            } else {
                                short(p)
                            }
                        })
                        .unwrap_or_else(|| t("Empty tree").into()),
                    id.revision.as_deref().map(short).unwrap_or_default(),
                ),
                Area::WorkingTree => ("HEAD".into(), t("Working tree").into()),
                Area::Staged => ("HEAD".into(), t("Index").into()),
                Area::Unstaged => (t("Index").into(), t("Working tree").into()),
                Area::Untracked | Area::Ignored => {
                    (t("Empty file").into(), t("Working tree").into())
                }
                Area::Conflict => (t("Unmerged").into(), t("Working tree").into()),
            }
        };
        let after = match &self.stash_origin {
            Some(origin) => format!("{} · {} · {}", origin.selector, t(origin.group), after),
            None => after,
        };
        let old_path = id.old_path.as_deref().unwrap_or(&id.path);
        let inclusion_checkbox = self
            .editable
            .as_ref()
            .and_then(|v| v.update(cx, |v, cx| v.inclusion_checkbox(cx)));
        let file = self
            .viewer
            .as_ref()
            .and_then(|v| v.read(cx).files().first());
        let status = file.map(|f| f.status());
        let metadata = file
            .map(|f| {
                f.extended_headers()
                    .iter()
                    .filter(|h| h.starts_with("old mode ") || h.starts_with("new mode "))
                    .map(|h| h.as_ref())
                    .collect::<Vec<&str>>()
                    .join(" · ")
            })
            .unwrap_or_default();
        // UnifiedDiffViewer stacks both non-empty revision titles vertically.
        let unified = self.preferred_mode == DiffMode::Unified;
        let inclusion_counts = self
            .editable
            .as_ref()
            .and_then(|v| v.read(cx).inclusion_counts(cx));
        let difference_count = inclusion_counts
            .filter(|_| !self.loading && self.error.is_none() && self.unavailable.is_none())
            .map(|(included, total)| {
                i18n::message(i18n::Message::DiffCount {
                    total,
                    included: (included != total).then_some(included),
                })
            });
        let title_cell = |revision: String,
                          path: Option<String>,
                          locked: bool,
                          fraction: f32,
                          checkbox: Option<AnyElement>| {
            h_flex()
                .when(!unified, |cell| cell.w(relative(fraction)).flex_shrink_0())
                .when(unified, |cell| cell.w_full())
                .min_w_0()
                .overflow_hidden()
                .px_1()
                .pt(px(2.))
                .pb(px(2.))
                .children(checkbox)
                .when(locked, |cell| {
                    cell.child(
                        Icon::default()
                            .path("jb/locked_dark.svg")
                            .size(px(16.))
                            .text_color(rgb(crate::ui_theme::color(cx, 0xced0d6, 0x000000))),
                    )
                })
                .child(
                    div()
                        .flex_shrink_0()
                        .ml_1()
                        .text_color(rgb(crate::ui_theme::color(cx, 0xbcbec4, 0x080808)))
                        .child(revision),
                )
                .when_some(path, |cell, path| {
                    let full_path = id.repository.join(&path).display().to_string();
                    cell.child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .ml_2()
                            .text_color(rgb(crate::ui_theme::color(cx, 0x73767c, 0x73767c)))
                            .child(crate::diff_path_title::path_title(path, full_path)),
                    )
                })
        };
        let after_path = (status == Some(DiffFileStatus::Added) || old_path != id.path)
            .then(|| id.path.display().to_string());
        let titles = div()
            .flex()
            .when(unified, |row| row.flex_col())
            .w_full()
            .flex_shrink_0()
            .border_b_1()
            .border_color(rgb(crate::ui_theme::color(cx, 0x26282c, 0xe9eaee)))
            .when(status != Some(DiffFileStatus::Added), |row| {
                row.child(title_cell(
                    before,
                    Some(old_path.display().to_string()),
                    self.editable
                        .as_ref()
                        .is_none_or(|v| !v.read(cx).editable_side(true)),
                    if status == Some(DiffFileStatus::Deleted) {
                        1.
                    } else {
                        self.split_ratio
                    },
                    None,
                ))
            })
            .when(status != Some(DiffFileStatus::Deleted), |row| {
                row.child(title_cell(
                    after,
                    after_path,
                    self.editable
                        .as_ref()
                        .is_none_or(|v| !v.read(cx).editable_side(false)),
                    if status == Some(DiffFileStatus::Added) {
                        1.
                    } else {
                        1. - self.split_ratio
                    },
                    inclusion_checkbox,
                ))
            });
        let content = if let Some(message) = self.unavailable {
            div().p_4().child(t(message)).into_any_element()
        } else if self.loading {
            div().p_4().child(t("Reading Git data…")).into_any_element()
        } else if let Some(error) = self.error.clone() {
            v_flex()
                .size_full()
                .items_center()
                .justify_center()
                .gap_2()
                .p_4()
                .child(t("Could not load the diff."))
                .child(
                    h_flex()
                        .gap_3()
                        .child(
                            Button::new("reload-diff")
                                .link()
                                .small()
                                .label(t("Reload diff"))
                                .on_click(cx.listener(|s, _, w, cx| s.activate(w, cx))),
                        )
                        .child(
                            Button::new("copy-diff-error")
                                .link()
                                .small()
                                .label(t("Copy error details"))
                                .on_click(move |_, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(error.clone()))
                                }),
                        ),
                )
                .into_any_element()
        } else if let Some(editable) = self.editable.as_ref() {
            editable.update(cx, |view, _| view.split_ratio = self.split_ratio);
            editable.clone().into_any_element()
        } else if let Some(viewer) = &self.viewer {
            if viewer.read(cx).files().is_empty() {
                div()
                    .p_4()
                    .child(t("No textual differences"))
                    .into_any_element()
            } else {
                Diff::new(viewer)
                    .split_ratio(self.split_ratio)
                    .size_full()
                    .soft_wrap(self.appearance.soft_wrap)
                    .line_number(self.appearance.line_numbers)
                    .change_indicator(DiffChangeIndicator::None)
                    .header_visible(false)
                    .hunk_separator(DiffHunkSeparator::LineInfo)
                    .into_any_element()
            }
        } else {
            div().into_any_element()
        };
        v_flex()
            .relative()
            .size_full()
            .min_h_0()
            .bg(rgb(crate::ui_theme::color(cx, 0x191a1c, 0xffffff)))
            .when_some(self.loading_focus.as_ref(), |view, focus| {
                view.track_focus(focus)
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|s, _, _, cx| s.clear_navigation_hint(cx)),
            )
            .on_scroll_wheel(cx.listener(|s, _, _, cx| s.clear_navigation_hint(cx)))
            .on_key_down(cx.listener(|s, _, _, cx| s.clear_navigation_hint(cx)))
            .when_some(self.modal_shortcuts, |v, scope| {
                v.key_context(scope)
                    .on_action(cx.listener(|s, _: &crate::ui_actions::NextChange, w, cx| {
                        s.navigate(true, w, cx)
                    }))
                    .on_action(
                        cx.listener(|s, _: &crate::ui_actions::PreviousChange, w, cx| {
                            s.navigate(false, w, cx)
                        }),
                    )
            })
            .on_action(
                cx.listener(|s, _: &crate::ui_actions::JumpToSource, window, cx| {
                    cx.stop_propagation();
                    s.open_source(window, cx);
                }),
            )
            .child(
                h_flex()
                    .when(self.embedded, |bar| {
                        bar.h(px(crate::ui_style::LOG_TOOLBAR_HEIGHT))
                            .border_b_1()
                            .bg(rgb(crate::ui_theme::color(cx, 0x191a1c, 0xffffff)))
                    })
                    .when(!self.embedded, |bar| {
                        bar.h(px(40.))
                            .mx(px(6.))
                            .mt(px(2.))
                            .rounded(px(6.))
                            .border_1()
                            .bg(rgb(crate::ui_theme::color(cx, 0x212326, 0xf7f8f9)))
                    })
                    .border_color(rgb(crate::ui_theme::color(cx, 0x26282c, 0xe9eaee)))
                    .flex_shrink_0()
                    .gap_2()
                    .px_2()
                    .child(
                        Button::new("previous-diff")
                            .ghost()
                            .small()
                            .icon(Icon::default().path("jb/up_dark.svg").size(px(16.)))
                            .tooltip(crate::keymap::hint(
                                t("Previous difference"),
                                self.modal_shortcuts.unwrap_or("Review"),
                                &crate::ui_actions::PreviousChange,
                                cx,
                            ))
                            .disabled(
                                self.loading || self.error.is_some() || self.unavailable.is_some(),
                            )
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(|s, _, w, cx| s.navigate(false, w, cx))),
                    )
                    .child(
                        Button::new("next-diff")
                            .ghost()
                            .small()
                            .icon(Icon::default().path("jb/down_dark.svg").size(px(16.)))
                            .tooltip(crate::keymap::hint(
                                t("Next difference"),
                                self.modal_shortcuts.unwrap_or("Review"),
                                &crate::ui_actions::NextChange,
                                cx,
                            ))
                            .disabled(
                                self.loading || self.error.is_some() || self.unavailable.is_some(),
                            )
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(|s, _, w, cx| s.navigate(true, w, cx))),
                    )
                    .child(
                        Button::new("jump-to-source")
                            .ghost()
                            .small()
                            .icon(Icon::default().path("jb/edit_dark.svg"))
                            .tooltip(crate::keymap::hint(
                                t("Jump to Source"),
                                self.modal_shortcuts.unwrap_or("Review"),
                                &crate::ui_actions::JumpToSource,
                                cx,
                            ))
                            .disabled(
                                self.loading
                                    || self.error.is_some()
                                    || self.unavailable.is_some()
                                    || self.viewer.is_none()
                                    || !self.source_available
                                    || self.source_callback.is_none(),
                            )
                            .on_click(cx.listener(|s, _, window, cx| s.open_source(window, cx))),
                    )
                    .child(
                        div()
                            .h(px(20.))
                            .border_l_1()
                            .border_color(rgb(crate::ui_theme::color(cx, 0x43454a, 0xdddfe4))),
                    )
                    .when(self.file_navigation, |toolbar| {
                        toolbar
                            .child(
                                Button::new("previous-file")
                                    .ghost()
                                    .small()
                                    .icon(Icon::default().path("jb/left_dark.svg").size(px(16.)))
                                    .tooltip(t("Previous file"))
                                    .disabled(self.unavailable.is_some() || self.chain.index() == 0)
                                    .on_click(cx.listener(|s, _, w, cx| s.move_file(false, w, cx))),
                            )
                            .child(
                                Popover::new("file-picker")
                                    .open(self.picker.is_some())
                                    .when_some(
                                        self.picker
                                            .as_ref()
                                            .map(|list| list.read(cx).focus_handle(cx)),
                                        |popup, focus| popup.track_focus(&focus),
                                    )
                                    .trigger(
                                        Button::new("choose-file")
                                            .link()
                                            .small()
                                            .child(
                                                div()
                                                    .text_color(rgb(crate::ui_theme::color(
                                                        cx, 0x6b9bfa, 0x2f5eb9,
                                                    )))
                                                    .child(i18n::message(
                                                        i18n::Message::FilePosition {
                                                            current: self.chain.index() + 1,
                                                            total: self.chain.len(),
                                                        },
                                                    )),
                                            )
                                            .disabled(
                                                self.unavailable.is_some() || self.chain.len() < 2,
                                            ),
                                    )
                                    .on_open_change(cx.listener(|s, open, w, cx| {
                                        if *open {
                                            s.open_picker(w, cx);
                                        } else {
                                            s.dismiss_picker(w, cx);
                                        }
                                    }))
                                    .content({
                                        let owner = cx.entity().downgrade();
                                        move |_, _, cx| {
                                            let picker = owner
                                                .upgrade()
                                                .and_then(|tab| tab.read(cx).picker.clone());
                                            div().w(px(360.)).h(px(320.)).children(picker.map(
                                                |list| {
                                                    List::new(&list)
                                                        .search_placeholder(t("Search files"))
                                                },
                                            ))
                                        }
                                    }),
                            )
                            .child(
                                Button::new("next-file")
                                    .ghost()
                                    .small()
                                    .icon(Icon::default().path("jb/right_dark.svg").size(px(16.)))
                                    .tooltip(t("Next file"))
                                    .disabled(
                                        self.unavailable.is_some()
                                            || self.chain.index() + 1 >= self.chain.len(),
                                    )
                                    .on_click(cx.listener(|s, _, w, cx| s.move_file(true, w, cx))),
                            )
                    })
                    .child(div().flex_1())
                    .when_some(difference_count, |toolbar, count| {
                        toolbar.child(
                            div()
                                .text_color(rgb(crate::ui_theme::color(cx, 0x8c8e93, 0x73767c)))
                                .text_size(px(12.))
                                .child(count),
                        )
                    })
                    .child({
                        let owner = cx.entity().downgrade();
                        crate::diff_settings::mode_selector(self.preferred_mode, move |mode, cx| {
                            let _ = owner.update(cx, |s, cx| s.set_view_mode(mode, cx));
                        })
                    })
                    .child(self.settings_button(cx)),
            )
            .when_some(
                (!self.loading && self.error.is_none() && !self.equality_notice_hidden)
                    .then(|| {
                        self.editable
                            .as_ref()
                            .and_then(|editor| editor.read(cx).equality_notice(cx))
                    })
                    .flatten(),
                |view, notice| {
                    view.child(
                        h_flex()
                            .w_full()
                            .flex_shrink_0()
                            .px_3()
                            .py_1()
                            .gap_2()
                            .bg(rgb(crate::ui_theme::color(cx, 0x233354, 0xe3ebfe)))
                            .child(div().flex_1().min_w_0().child(t(notice)))
                            .child(
                                Button::new("hide-equality-notice")
                                    .link()
                                    .small()
                                    .label(t("Hide"))
                                    .on_click(cx.listener(|s, _, _, cx| {
                                        s.equality_notice_hidden = true;
                                        cx.notify();
                                    })),
                            ),
                    )
                },
            )
            .when_some(
                self.disk_error
                    .clone()
                    .or_else(|| self.preference_error.clone()),
                |view, error| {
                    view.child(
                        h_flex()
                            .px_3()
                            .py_1()
                            .gap_2()
                            .child(
                                div()
                                    .text_color(rgb(crate::ui_theme::color(cx, 0xf2a6a6, 0xc54e58)))
                                    .child(t(if self.disk_error.is_some() {
                                        "Could not refresh diff"
                                    } else {
                                        "Could not save Diff preferences. Try the setting again."
                                    })),
                            )
                            .child(
                                Button::new("copy-diff-preference-error")
                                    .link()
                                    .small()
                                    .label(t("Copy error details"))
                                    .on_click(move |_, _, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            error.clone(),
                                        ))
                                    }),
                            ),
                    )
                },
            )
            .child(
                v_flex()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .when(self.unavailable.is_none() && self.error.is_none(), |view| {
                        view.child(titles)
                    })
                    .when(self.unavailable.is_none() && !metadata.is_empty(), |view| {
                        view.child(div().px_3().py_1().text_sm().child(metadata))
                    })
                    .child(div().flex_1().min_h_0().child(content))
                    .when(
                        !unified
                            && !self.loading
                            && self.error.is_none()
                            && self.unavailable.is_none()
                            && (self.editable.is_some()
                                || self.viewer.as_ref().is_some_and(|v| {
                                    !v.read(cx).is_three_way()
                                        && v.read(cx).files().iter().any(|f| {
                                            !matches!(
                                                f.status(),
                                                DiffFileStatus::Added | DiffFileStatus::Deleted
                                            )
                                        })
                                })),
                        |view| {
                            let owner = cx.entity().downgrade();
                            view.child(crate::diff_splitter::handle(
                                self.split_ratio,
                                self.split_dragging.clone(),
                                std::rc::Rc::new(move |ratio, cx| {
                                    let _ = owner.update(cx, |s, cx| s.set_split_ratio(ratio, cx));
                                }),
                            ))
                        },
                    ),
            )
            .when_some(self.navigation_boundary, |view, next| {
                view.child(
                    div()
                        .absolute()
                        .bottom(px(12.))
                        .left(px(24.))
                        .px_3()
                        .py_1()
                        .rounded(px(4.))
                        .bg(rgb(crate::ui_theme::color(cx, 0x34373c, 0xe9eaee)))
                        .text_size(px(12.))
                        .child(t(if next {
                            "Press again to go to the next file"
                        } else {
                            "Press again to go to the previous file"
                        })),
                )
            })
    }
}

#[cfg(all(test, feature = "desktop-tests"))]
mod editable_navigation_tests {
    extern crate gpui_kit as gpui;
    use super::{Area, Chain, DiffFile, DiffState, DiffTab, Target};
    use gpui::AppContext as _;
    struct Empty;
    impl gpui::Render for Empty {
        fn render(
            &mut self,
            _: &mut gpui::Window,
            _: &mut gpui::Context<Self>,
        ) -> impl gpui::IntoElement {
            gpui::div()
        }
    }
    #[gpui::test]
    fn working_comparison_loader_pins_baseline_and_preserves_display_orientation(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(gpui::component::init);
        let root =
            std::env::temp_dir().join(format!("plico-working-compare-tab-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        struct Cleanup(std::path::PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(root.clone());
        let git = |path: &std::path::Path, args: &[&str]| {
            let output = std::process::Command::new("git")
                .arg("-C")
                .arg(path)
                .args([
                    "-c",
                    "user.name=Test",
                    "-c",
                    "user.email=test@example.invalid",
                    "-c",
                    "commit.gpgsign=false",
                    "-c",
                    "core.hooksPath=disabled-hooks",
                ])
                .args(args)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "git {args:?} in {} exited {}: {}",
                path.display(),
                output.status,
                String::from_utf8_lossy(&output.stderr)
            );
            String::from_utf8(output.stdout).unwrap()
        };
        git(&root, &["init", "-b", "main"]);
        std::fs::write(root.join("base"), "base").unwrap();
        git(&root, &["add", "base"]);
        git(&root, &["commit", "-m", "base"]);
        let old = git(&root, &["rev-parse", "HEAD"]);
        std::fs::write(root.join("base"), "new HEAD\n").unwrap();
        git(&root, &["add", "base"]);
        git(&root, &["commit", "-m", "advance"]);
        std::fs::write(root.join("base"), "local\n").unwrap();
        let change = plico::working_comparison::Change {
            before: Some(plico::working_comparison::Endpoint::WorkingTree {
                path: "base".into(),
            }),
            after: Some(plico::working_comparison::Endpoint::Revision {
                commit: old.trim().into(),
                path: "base".into(),
            }),
        };
        let mut tabs = Vec::new();
        let (_, cx) = cx.add_window_view(|window, cx| {
            for change in [change.clone(), change.reversed()] {
                let (target, chain) = Chain::working_comparison(
                    plico::git::Repository::new(root.clone()),
                    vec![change],
                    0,
                )
                .unwrap();
                let view = cx.new(|_| DiffTab::new(target, chain));
                view.update(cx, |s, cx| s.activate_with_focus(false, window, cx));
                tabs.push(view);
            }
            Empty
        });
        cx.run_until_parked();
        for (index, tab) in tabs.iter().enumerate() {
            tab.read_with(cx, |s, cx| {
                assert!(!s.loading);
                assert!(s.error.is_none(), "{:?}", s.error);
                let (contents, ..) = s
                    .pending_editable
                    .as_ref()
                    .expect("editable working comparison");
                assert_eq!(contents.original, "base");
                assert_eq!(contents.working.text(), "local\n");
                let files = s.viewer.as_ref().unwrap().read(cx).files();
                let (before, after) = if index == 0 {
                    ("local\n", "base")
                } else {
                    ("base", "local\n")
                };
                assert_eq!(
                    files[0].source(gpui::component::diff::DiffSide::Original),
                    before
                );
                assert_eq!(
                    files[0].source(gpui::component::diff::DiffSide::Modified),
                    after
                );
            });
        }
    }
    #[gpui::test]
    fn gitlink_initial_load_uses_readonly_diff(cx: &mut gpui::TestAppContext) {
        cx.update(gpui::component::init);
        let root = std::env::temp_dir().join(format!("plico-gitlink-tab-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        struct Cleanup(std::path::PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(root.clone());
        let git = |path: &std::path::Path, args: &[&str]| {
            let output = std::process::Command::new("git")
                .arg("-C")
                .arg(path)
                .args([
                    "-c",
                    "user.name=Test",
                    "-c",
                    "user.email=test@example.invalid",
                    "-c",
                    "commit.gpgsign=false",
                    "-c",
                    "core.hooksPath=disabled-hooks",
                ])
                .args(args)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            String::from_utf8(output.stdout).unwrap()
        };
        git(&root, &["init", "-b", "main"]);
        std::fs::write(root.join("base"), "base").unwrap();
        git(&root, &["add", "base"]);
        git(&root, &["commit", "-m", "base"]);
        let old = git(&root, &["rev-parse", "HEAD"]);
        let child = root.join("child");
        std::fs::create_dir(&child).unwrap();
        git(&child, &["init", "-b", "main"]);
        std::fs::write(child.join("file"), "child").unwrap();
        git(&child, &["add", "file"]);
        git(&child, &["commit", "-m", "child"]);
        git(
            &root,
            &[
                "update-index",
                "--add",
                "--cacheinfo",
                &format!("160000,{},child", old.trim()),
            ],
        );
        git(&root, &["commit", "-m", "gitlink"]);
        let change = plico::git::Change {
            path: "child".into(),
            old_path: None,
            status: "M".into(),
            area: Area::Unstaged,
        };
        let target = Target::new(plico::git::Repository::new(root), None, change.clone()).unwrap();
        let chain = Chain::new(&target, &[change]).unwrap();
        let mut tab = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|_| DiffTab::new(target, chain));
            view.update(cx, |s, cx| s.activate_with_focus(false, window, cx));
            tab = Some(view);
            Empty
        });
        cx.run_until_parked();
        tab.unwrap().read_with(cx, |s, cx| {
            assert!(!s.loading);
            assert!(s.error.is_none(), "{:?}", s.error);
            assert!(s.pending_editable.is_none());
            assert!(!s.source_available);
            assert!(!s.viewer.as_ref().unwrap().read(cx).files().is_empty());
        });
    }
    #[gpui::test]
    fn readonly_tab_has_full_scroll_extent_without_f7(cx: &mut gpui::TestAppContext) {
        cx.update(gpui::component::init);
        let mut viewer = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let before = (0..500)
                .map(|n| format!("const line{n} = {n};\n"))
                .collect::<String>();
            let after = before.replace("= 250;", "= 999;");
            let state = cx.new(|cx| {
                DiffState::new(
                    [DiffFile::from_sources(
                        Some(("index.tsx", before.as_str())),
                        Some(("index.tsx", after.as_str())),
                    )
                    .unwrap()],
                    cx,
                )
            });
            state.update(cx, |s, cx| {
                s.set_context_lines(None, cx);
                s.set_mode(gpui::component::diff::DiffMode::Split, cx);
            });
            viewer = Some(state.clone());
            struct Body(gpui::Entity<DiffState>);
            impl gpui::Render for Body {
                fn render(
                    &mut self,
                    _: &mut gpui::Window,
                    _: &mut gpui::Context<Self>,
                ) -> impl gpui::IntoElement {
                    use gpui::{ParentElement as _, Styled as _};
                    gpui::component::v_flex()
                        .size_full()
                        .min_h_0()
                        .child(gpui::div().h(gpui::px(64.)).flex_shrink_0())
                        .child(
                            gpui::div().flex_1().min_h_0().child(
                                gpui::component::diff::Diff::new(&self.0)
                                    .split_ratio(0.3)
                                    .size_full()
                                    .soft_wrap(false)
                                    .header_visible(false),
                            ),
                        )
                }
            }
            let body = cx.new(|_| Body(state));
            gpui::component::Root::new(body, window, cx)
        });
        let viewer = viewer.unwrap();
        for (mode, width) in [
            (gpui::component::diff::DiffMode::Split, 1200.),
            (gpui::component::diff::DiffMode::Split, 900.),
            (gpui::component::diff::DiffMode::Unified, 900.),
        ] {
            cx.simulate_resize(gpui::size(gpui::px(width), gpui::px(800.)));
            viewer.update(cx, |s, cx| s.set_mode(mode, cx));
            for _ in 0..3 {
                cx.run_until_parked();
                cx.update(|window, cx| {
                    let _ = window.draw(cx);
                });
            }
            viewer.read_with(cx, |state, _| {
                let (rows, viewport, travel) = state.test_scroll_metrics();
                assert!(rows >= 500, "full file must be projected: {rows}");
                assert!(viewport.height > gpui::px(0.) && viewport.height < gpui::px(800.), "bounded viewport: {viewport:?}");
                assert!(travel > viewport.height * 3., "500 lines must be scrollable without F7 ({mode:?}, width {width}): viewport={viewport:?}, travel={travel:?}");
            });
        }
    }
    #[gpui::test]
    fn cross_file_navigation_retains_editor_focus_after_loading(cx: &mut gpui::TestAppContext) {
        cx.update(gpui::component::init);
        let mut tab = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let change = |name: &str| plico::git::Change {
                area: Area::Unstaged,
                path: name.into(),
                old_path: None,
                status: "M".into(),
            };
            let target = Target::new(
                plico::git::Repository::new("missing-fixture"),
                None,
                change("a.txt"),
            )
            .unwrap();
            let chain = Chain::new(&target, &[change("a.txt"), change("b.txt")]).unwrap();
            let view = cx.new(|_| DiffTab::new(target, chain));
            tab = Some(view.clone());
            gpui::component::Root::new(view, window, cx)
        });
        let tab = tab.unwrap();
        let unrelated = cx.update(|_, cx| cx.focus_handle());
        for (working, mode, moved_away) in [
            (true, gpui::component::diff::DiffMode::Split, false),
            (false, gpui::component::diff::DiffMode::Split, false),
            (false, gpui::component::diff::DiffMode::Unified, false),
            (true, gpui::component::diff::DiffMode::Unified, false),
            (true, gpui::component::diff::DiffMode::Split, true),
        ] {
            for embedded in [false, true] {
                for next in [true, false] {
                    cx.update(|window, cx| {
                        tab.update(cx, |s, cx| {
                            s.embedded = embedded;
                            s.move_file(next, window, cx);
                            // Freeze the Git completion so an actual loading frame is painted.
                            s.task = gpui::Task::ready(());
                        })
                    });
                    for _ in 0..2 {
                        cx.update(|window, cx| {
                            let _ = window.draw(cx);
                        });
                    }
                    cx.update(|window, cx| {
                        tab.update(cx, |s, cx| {
                            if moved_away {
                                unrelated.focus(window, cx);
                            }
                            s.preferred_mode = mode;
                            s.viewer.as_ref().unwrap().update(cx, |v, cx| {
                                v.set_files(
                                    vec![
                                        DiffFile::from_sources(
                                            Some(("a.txt", "old\n")),
                                            Some(("a.txt", "new\n")),
                                        )
                                        .unwrap(),
                                    ],
                                    cx,
                                )
                            });
                            s.pending_editable = working.then(|| {
                                (
                                    plico::working_copy::Contents {
                                        original: "old\n".into(),
                                        working: plico::file_document::Document::new(
                                            b"new\n".to_vec(),
                                        )
                                        .unwrap(),
                                    },
                                    Default::default(),
                                    (
                                        s.viewer.as_ref().unwrap().read(cx).files()[0].clone(),
                                        "new\n".into(),
                                    ),
                                )
                            });
                            s.loading = false;
                            cx.notify();
                        })
                    });
                    for _ in 0..3 {
                        cx.update(|window, cx| {
                            let _ = window.draw(cx);
                        });
                    }
                    cx.update(|window, cx| {
                        tab.update(cx, |s, cx| {
                            let actual = window.focused(cx);
                            if moved_away {
                                assert_eq!(
                                    actual,
                                    Some(unrelated.clone()),
                                    "loading must not steal focus"
                                );
                                return;
                            }
                            s.focus_viewer(window, cx);
                            assert_eq!(
                                actual,
                                window.focused(cx),
                                "cross-file focus was lost (embedded={embedded}, next={next})"
                            );
                        })
                    });
                }
            }
        }
    }
    #[gpui::test]
    fn readonly_f7_stops_at_last_change(cx: &mut gpui::TestAppContext) {
        let state = cx.new(|cx| {
            DiffState::new(
                [DiffFile::from_sources(
                    Some(("a.txt", "head\nold first\nmiddle\nold last\ntail\n")),
                    Some(("a.txt", "head\nnew first\nmiddle\nnew last\ntail\n")),
                )
                .unwrap()],
                cx,
            )
        });
        state.update(cx, |s, cx| {
            s.set_context_lines(None, cx);
            assert!(s.try_move_change(true, cx));
            assert!(s.try_move_change(true, cx));
            let end = s.source_position();
            assert!(!s.try_move_change(true, cx));
            assert_eq!(s.source_position(), end);
            assert!(s.try_move_change(false, cx));
            assert!(!s.try_move_change(false, cx));
        });
    }
    // Exercise real pointer events: calling navigate twice skips mouse-down handlers.
    #[gpui::test]
    fn toolbar_difference_buttons_can_cross_file_boundary(cx: &mut gpui::TestAppContext) {
        cx.update(gpui::component::init);
        let mut tab = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let change = |name: &str| plico::git::Change {
                area: Area::Unstaged,
                path: name.into(),
                old_path: None,
                status: "M".into(),
            };
            let target = Target::new(
                plico::git::Repository::new("missing-fixture"),
                None,
                change("a.txt"),
            )
            .unwrap();
            let chain = Chain::new(&target, &[change("a.txt"), change("b.txt")]).unwrap();
            let view = cx.new(|_| DiffTab::new(target, chain));
            tab = Some(view.clone());
            gpui::component::Root::new(view, window, cx)
        });
        let tab = tab.unwrap();
        for embedded in [false, true] {
            tab.update(cx, |s, _| s.embedded = embedded);
            for next in [true, false] {
                let position = gpui::point(gpui::px(if next { 60. } else { 24. }), gpui::px(22.));
                for click in 0..2 {
                    cx.update(|window, cx| {
                        let _ = window.draw(cx);
                    });
                    cx.simulate_mouse_move(position, None, Default::default());
                    cx.simulate_click(position, Default::default());
                    if click == 0 {
                        tab.read_with(cx, |s, _| {
                            assert_eq!(
                                s.navigation_boundary,
                                Some(next),
                                "click must reach difference action"
                            );
                            assert!(!s.loading, "first boundary click must not load a file");
                        });
                        // A content click cancels confirmation, while another arrow click must not.
                        cx.simulate_click(
                            gpui::point(gpui::px(200.), gpui::px(200.)),
                            Default::default(),
                        );
                        tab.read_with(cx, |s, _| assert_eq!(s.navigation_boundary, None));
                        cx.simulate_click(position, Default::default());
                        tab.read_with(cx, |s, _| assert_eq!(s.navigation_boundary, Some(next)));
                    }
                }
                tab.read_with(cx, |s, _| {
                    assert_eq!(
                        s.chain.index(),
                        usize::from(next),
                        "repeated toolbar clicks must cross files"
                    );
                });
                // Freeze asynchronous Git loading: this test covers pointer dispatch at the boundary.
                tab.update(cx, |s, cx| {
                    s.deactivate(cx);
                    s.error = None;
                    s.unavailable = None;
                });
            }
        }
    }

    #[gpui::test]
    fn f7_boundary_hint_expires_without_another_key(cx: &mut gpui::TestAppContext) {
        cx.update(gpui::component::init);
        let mut tab = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let change = |name: &str| plico::git::Change {
                area: Area::Unstaged,
                path: name.into(),
                old_path: None,
                status: "M".into(),
            };
            let target = Target::new(
                plico::git::Repository::new("missing-fixture"),
                None,
                change("a.txt"),
            )
            .unwrap();
            let chain = Chain::new(&target, &[change("a.txt"), change("b.txt")]).unwrap();
            let view = cx.new(|_| DiffTab::new(target, chain));
            view.update(cx, |s, cx| s.navigate(true, window, cx));
            tab = Some(view);
            let empty = cx.new(|_| Empty);
            gpui::component::Root::new(empty, window, cx)
        });
        cx.run_until_parked();
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(6));
        cx.run_until_parked();
        tab.unwrap()
            .read_with(cx, |s, _| assert_eq!(s.navigation_boundary, None));
    }
    #[gpui::test]
    fn unchanged_preview_updates_navigation_without_resetting_view(cx: &mut gpui::TestAppContext) {
        cx.update(gpui::component::init);
        let (_, cx) = cx.add_window_view(|window, cx| {
            use plico::combined_changes::{Change, Revision};
            let (target, chain) = Chain::combined(
                plico::git::Repository::new("fixture"),
                ["a.txt", "b.txt", "c.txt"]
                    .iter()
                    .map(|name| Change {
                        before: None,
                        after: Some(Revision {
                            revision: "2".repeat(40),
                            path: (*name).into(),
                        }),
                    })
                    .collect(),
                0,
            )
            .unwrap();
            let subset = chain.subset(&[0, 2]).unwrap();
            let tab = cx.new(|_| DiffTab::new(target.clone(), chain));
            tab.update(cx, |s, cx| {
                s.last_source_position = Some((true, 42));
                let generation = s.generation;
                s.sync_source_selection(Some((target, subset)), true, window, cx);
                assert_eq!(s.chain.len(), 2);
                assert_eq!(s.chain.changes()[1].path, std::path::Path::new("c.txt"));
                assert_eq!(s.generation, generation);
                assert_eq!(s.last_source_position, Some((true, 42)));
            });
            let empty = cx.new(|_| Empty);
            gpui::component::Root::new(empty, window, cx)
        });
        cx.run_until_parked();
    }
    #[gpui::test]
    fn f7_boundary_requires_second_press_and_does_not_wrap(cx: &mut gpui::TestAppContext) {
        cx.update(gpui::component::init);
        let (_, cx) = cx.add_window_view(|window, cx| {
            let change = |name: &str| plico::git::Change {
                area: Area::Unstaged,
                path: name.into(),
                old_path: None,
                status: "M".into(),
            };
            let target = Target::new(
                plico::git::Repository::new("missing-fixture"),
                None,
                change("a.txt"),
            )
            .unwrap();
            let chain = Chain::new(&target, &[change("a.txt"), change("b.txt")]).unwrap();
            let tab = cx.new(|_| DiffTab::new(target, chain));
            tab.update(cx, |s, cx| {
                s.navigate(true, window, cx);
                assert_eq!(s.chain.index(), 0);
                assert_eq!(s.navigation_boundary, Some(true));
                s.navigate(true, window, cx);
                assert_eq!(s.chain.index(), 1);
                s.deactivate(cx);
                s.navigate(true, window, cx);
                s.navigate(true, window, cx);
                assert_eq!(s.chain.index(), 1);
                assert_eq!(s.navigation_boundary, None);
            });
            let empty = cx.new(|_| Empty);
            gpui::component::Root::new(empty, window, cx)
        });
        cx.run_until_parked();
    }
    #[gpui::test]
    fn jump_to_source_defers_owner_switch_until_diff_update_ends(cx: &mut gpui::TestAppContext) {
        use std::{cell::Cell, rc::Rc};
        cx.update(gpui::component::init);
        let switched = Rc::new(Cell::new(false));
        let mut tab = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let target = Target::new(
                plico::git::Repository::new("fixture"),
                None,
                plico::git::Change {
                    area: Area::Unstaged,
                    path: "a.txt".into(),
                    old_path: None,
                    status: "M".into(),
                },
            )
            .unwrap();
            let chain = Chain::new(&target, &[target.change().clone()]).unwrap();
            let viewer = cx.new(|cx| {
                DiffState::new(
                    [
                        DiffFile::from_sources(Some(("a.txt", "old\n")), Some(("a.txt", "new\n")))
                            .unwrap(),
                    ],
                    cx,
                )
            });
            let view = cx.new(|_| {
                let mut s = DiffTab::new(target, chain);
                s.viewer = Some(viewer);
                s.source_available = true;
                s
            });
            let weak = view.downgrade();
            let switched = switched.clone();
            view.update(cx, |s, _| {
                s.source_callback = Some(Rc::new(move |_, _, cx| {
                    weak.update(cx, |s, cx| s.deactivate(cx)).unwrap();
                    switched.set(true);
                }))
            });
            tab = Some(view.clone());
            let empty = cx.new(|_| Empty);
            gpui::component::Root::new(empty, window, cx)
        });
        cx.update(|window, cx| {
            tab.as_ref()
                .unwrap()
                .update(cx, |s, cx| s.open_source(window, cx))
        });
        cx.run_until_parked();
        assert!(switched.get());
    }
}
