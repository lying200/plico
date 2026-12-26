use super::*;
use crate::diff_tab::DefinitionSurface;
use gpui_kit::component::diff::DiffSide;
use gpui_kit::component::input::RopeExt as _;
use plico::working_comparison::Endpoint;

pub(super) struct Source {
    pub request: Request,
    pub anchor: Point<Pixels>,
    pub focus: FocusHandle,
    pub editor: Option<EditorSnapshot>,
    pub diff: Option<(Entity<DiffTab>, diff_target::Identity)>,
}

/// A rope clone shares unchanged storage. Checking focus alone misses IME edits,
/// document reloads and caret moves which do not produce a key-down event.
#[derive(Clone)]
pub(super) struct EditorSnapshot {
    pub editor: Entity<EditorState>,
    pub projected: bool,
    text: gpui_kit::component::Rope,
    cursor: usize,
    selection: std::ops::Range<usize>,
}

impl EditorSnapshot {
    fn new(editor: Entity<EditorState>, projected: bool, cx: &App) -> Self {
        let state = editor.read(cx);
        Self {
            text: state.text().clone(),
            cursor: state.cursor(),
            selection: state.selected_range(),
            editor,
            projected,
        }
    }

    pub(super) fn current(&self, cx: &App) -> bool {
        let state = self.editor.read(cx);
        state.cursor() == self.cursor
            && state.selected_range() == self.selection
            && state.text() == &self.text
    }
}

fn hit(
    editor: &Entity<EditorState>,
    point: Option<Point<Pixels>>,
    w: &mut Window,
    cx: &mut App,
) -> Option<(usize, Point<Pixels>)> {
    if let Some(point) = point {
        let offset = editor.update(cx, |state, cx| {
            let index = state.character_index_for_point(point, w, cx)?;
            let offset = state.text().offset_utf16_to_offset(index);
            let pos = state.text().offset_to_position(offset);
            state.set_cursor_position(pos, w, cx);
            state.focus_handle(cx).focus(w, cx);
            Some(offset)
        })?;
        return Some((offset, point));
    }
    let state = editor.read(cx);
    if !state.focus_handle(cx).is_focused(w) {
        return None;
    }
    Some((
        state.cursor(),
        state
            .cursor_layout()
            .map(|(b, _)| b.bottom_left())
            .unwrap_or(w.mouse_position()),
    ))
}

fn endpoint(target: &diff_target::Target, original: bool) -> Option<(PathBuf, Scope)> {
    let id = target.identity();
    if let Some(c) = target.committed_endpoints() {
        let r = if original { c.before } else { c.after }?;
        return Some((r.path, Scope::Revision(r.revision)));
    }
    if let Some(c) = id.working_comparison.as_ref() {
        return Some(
            match (if original { &c.before } else { &c.after }).as_ref()? {
                Endpoint::Revision { path, commit } => {
                    (path.clone(), Scope::Revision(commit.clone()))
                }
                Endpoint::WorkingTree { path } => (path.clone(), Scope::Working),
            },
        );
    }
    let path = if original {
        id.old_path.as_ref().unwrap_or(&id.path)
    } else {
        &id.path
    };
    let scope = if !original && target.working_tree_document().is_some() {
        Scope::Working
    } else {
        Scope::Buffer
    };
    Some((path.clone(), scope))
}

impl Review {
    pub(super) fn definition_diff(&self) -> Option<Entity<DiffTab>> {
        if let Some(i) = self.active_diff_index() {
            return self.tabs.get(i).cloned();
        }
        if self.bottom_preview && self.editor_tabs.active().is_none() {
            return self.local_preview.clone();
        }
        None
    }

    pub(super) fn definition_source(
        &self,
        point: Option<Point<Pixels>>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Source> {
        if let Some(file) = self.active_file_index().and_then(|i| self.file_tabs.get(i)) {
            let tab = file.read(cx);
            let editor = tab.definition_editor()?;
            let path = tab.path.clone();
            let root = tab.root().to_path_buf();
            let (offset, anchor) = hit(&editor, point, w, cx)?;
            let state = editor.read(cx);
            return Some(Source {
                request: Request {
                    path,
                    root,
                    scope: Scope::Working,
                    text: state.text().to_string(),
                    offset,
                    drafts: Default::default(),
                },
                focus: state.focus_handle(cx),
                editor: Some(EditorSnapshot::new(editor, false, cx)),
                diff: None,
                anchor,
            });
        }
        let tab = self.definition_diff()?;
        let target = tab.read(cx).target.clone();
        let surface = tab.read(cx).definition_surface()?;
        let (original, text, offset, anchor, focus, editor) = match surface {
            DefinitionSurface::Editor(surface) => {
                let (side, editor, (offset, anchor)) =
                    surface.read(cx).definition_editors().into_iter().find_map(
                        |(side, editor)| {
                            let loc = hit(&editor, point, w, cx)?;
                            Some((side, editor, loc))
                        },
                    )?;
                let (original, text, offset, unified) =
                    surface.update(cx, |s, cx| s.definition_text(side, offset, cx))?;
                (
                    original,
                    text,
                    offset,
                    anchor,
                    editor.read(cx).focus_handle(cx),
                    Some(EditorSnapshot::new(editor, unified, cx)),
                )
            }
            DefinitionSurface::Viewer(viewer) => {
                let view = viewer.read(cx);
                if view.is_three_way() {
                    return None;
                }
                let anchor = point.unwrap_or_else(|| w.mouse_position());
                let (file, side, offset) = match point {
                    Some(pos) => view.source_at_point(pos)?,
                    None if view.focus_handle(cx).is_focused(w) => view.source_cursor()?,
                    _ => return None,
                };
                let text = view.files().get(file)?.source(side).to_owned();
                let focus = view.focus_handle(cx);
                focus.focus(w, cx);
                let line = text.get(..offset)?.bytes().filter(|&b| b == b'\n').count();
                tab.update(cx, |t, cx| {
                    t.restore_navigation_position(side == DiffSide::Original, line, cx)
                });
                (
                    side == DiffSide::Original,
                    text,
                    offset,
                    anchor,
                    focus,
                    None,
                )
            }
        };
        let (path, scope) = endpoint(&target, original)?;
        Some(Source {
            request: Request {
                root: target.identity().repository.clone(),
                path,
                scope,
                text,
                offset,
                drafts: Default::default(),
            },
            focus,
            editor,
            anchor,
            diff: Some((tab, target.identity().clone())),
        })
    }
}
