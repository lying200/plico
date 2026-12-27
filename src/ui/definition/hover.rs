use super::*;
use crate::diff_tab::DefinitionSurface;
use gpui_kit::component::Rope;

pub(in crate::ui) struct Hover {
    editor: WeakEntity<EditorState>,
    text: Rope,
    offset: usize,
    syntax: Option<lookup::HoverSyntax>,
    _task: Task<()>,
}

impl Hover {
    fn paint(&self, editor: &Entity<EditorState>, cx: &mut App) {
        let range = self
            .syntax
            .as_ref()
            .and_then(|tree| tree.range(self.offset));
        if editor.read(cx).navigation_link() == range.as_ref() {
            return;
        }
        let color = rgb(crate::ui_theme::color(cx, 0x548af7, 0x1750eb)).into();
        editor.update(cx, |state, cx| {
            state.set_navigation_link(range.map(|r| (r, color)), cx)
        });
    }
}

impl Review {
    pub(in crate::ui) fn clear_definition_hover(&mut self, cx: &mut Context<Self>) {
        if let Some(hover) = self.definition_hover.take()
            && let Some(editor) = hover.editor.upgrade()
        {
            editor.update(cx, |state, cx| state.set_navigation_link(None, cx));
        }
    }

    // Looking up a hover must never change the user's caret, focus or history.
    fn hover_editor(
        &self,
        point: Point<Pixels>,
        cx: &App,
    ) -> Option<(Entity<EditorState>, PathBuf, usize)> {
        if let Some(i) = self.active_file_index() {
            let tab = self.file_tabs.get(i)?.read(cx);
            let editor = tab.definition_editor()?;
            let offset = editor.read(cx).text_offset_at_point(point)?;
            return Some((editor, tab.path.clone(), offset));
        }
        let tab = self.definition_diff()?;
        let diff = tab.read(cx);
        let DefinitionSurface::Editor(surface) = diff.definition_surface()? else {
            return None;
        };
        surface
            .read(cx)
            .definition_editors()
            .into_iter()
            .find_map(|(old, editor)| {
                let offset = editor.read(cx).text_offset_at_point(point)?;
                let id = diff.target.identity();
                let path = if old {
                    id.old_path.as_ref().unwrap_or(&id.path)
                } else {
                    &id.path
                };
                Some((editor, path.clone(), offset))
            })
    }

    pub(in crate::ui) fn update_definition_hover(
        &mut self,
        point: Point<Pixels>,
        modifiers: Modifiers,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !modifiers.control
            || modifiers.alt
            || modifiers.shift
            || modifiers.platform
            || self.settings_open
            || self.welcome
            || self.operation.busy()
            || self.main_menu_popup.is_some()
            || self.adjacent_menu.is_some()
            || w.has_active_dialog(cx)
            || w.has_active_sheet(cx)
        {
            self.clear_definition_hover(cx);
            return;
        }
        let Some((editor, path, offset)) = self.hover_editor(point, cx) else {
            self.clear_definition_hover(cx);
            return;
        };
        let state = editor.read(cx);
        if let Some(hover) = &mut self.definition_hover
            && hover.editor == editor.downgrade()
            && state.has_text_snapshot(&hover.text)
        {
            if hover.offset != offset {
                hover.offset = offset;
                hover.paint(&editor, cx);
            }
            return;
        }
        let text = state.text().clone();
        self.clear_definition_hover(cx);
        let snapshot = text.clone();
        let task = cx.spawn_in(w, async move |view, cx| {
            // A quick Ctrl+click shouldn't pay for both hover and navigation.
            cx.background_executor()
                .timer(Duration::from_millis(24))
                .await;
            let syntax = cx
                .background_spawn(async move { lookup::HoverSyntax::new(&path, &snapshot) })
                .await;
            let _ = view.update_in(cx, |s, _, cx| {
                let Some(hover) = &mut s.definition_hover else {
                    return;
                };
                if let Some(editor) = hover.editor.upgrade()
                    && editor.read(cx).has_text_snapshot(&hover.text)
                {
                    hover.syntax = syntax;
                    hover.paint(&editor, cx);
                }
            });
        });
        self.definition_hover = Some(Hover {
            editor: editor.downgrade(),
            text,
            offset,
            syntax: None,
            _task: task,
        });
    }
}
